use super::*;
use chrono::{DateTime, Utc};
use peglane_core::validate_repo;
use std::collections::{BTreeMap, HashSet};

impl Handler for Shared {
    fn summary(&self) -> Value {
        self.lock().store.summary().unwrap_or_else(|_| json!({}))
    }
    fn delta(&self, summary: Value) -> Result<Value> {
        let s = self.lock();
        Ok(json!({"events":s.store.delta(&summary)?,"presence":s.sessions.list()}))
    }
    fn apply(&self, node_id: &str, mut delta: Value) -> Result<()> {
        let mut s = self.lock();
        let sessions: Vec<Value> = serde_json::from_value(delta["presence"].take())?;
        ensure!(
            sessions.iter().all(|v| v["node_id"] == node_id),
            "Invalid presence"
        );
        s.store.apply(delta["events"].take())?;
        s.remote.insert(node_id.to_string(), sessions);
        Ok(())
    }
    fn vote(&self, p: Value) -> Result<Value> {
        let mut s = self.lock();
        let stamp: Stamp = serde_json::from_value(p["stamp"].clone())?;
        s.store.observe(&stamp);
        let id = canonical(p["card"].as_str().context("Missing card")?)?;
        if let Some(pr) = p["pr_id"].as_str()
            && let Some(reply) = tasks::pr_blocker(&s, pr, &id, &p["holder"])?
        {
            return Ok(reply);
        }
        s.ballots.vote(&s.lookup(&id)?, &p)
    }
}

pub(super) fn github_fields(repo: &str, number: u64, data: &Value) -> Value {
    let (kind, page) = if data["kind"] == "pr" {
        ("pr", "pull")
    } else {
        ("issue", "issues")
    };
    let mut fields = json!({
        "kind":kind,"repo":repo,"number":number,
        "title":data["title"].as_str().map(str::to_owned).unwrap_or_else(||format!("{repo}#{number}")),
        "url":format!("https://github.com/{repo}/{page}/{number}"),
        "labels":data["labels"],"assignees":data["assignees"],
        "pr":data["pr"].as_u64(),"pr_repo":data["pr_repo"],
    });
    if github::is_complete(kind, data["state"].as_str().unwrap_or_default()) {
        fields["status"] = json!("done");
        if kind == "pr" {
            fields["merged"] = json!(true);
        } else if let Some(at) = github::closed_at(data) {
            fields["closed_at"] = json!(at);
        }
    }
    fields
}

// A successful refresh selects a viewer on this PC only. A PC which has
// never refreshed can still see the current lists shared by its peers.
pub(super) fn created_feeds(cards: &[Value], node: &str) -> HashSet<String> {
    let own = format!("sync:created:{node}");
    let mut accounts = HashSet::new();
    for card in cards.iter().filter(|c| c["kind"] == "sync") {
        if let Some(login) = card["created_feed"].as_str() {
            if card["id"] == own {
                return HashSet::from([login.to_owned()]);
            }
            accounts.insert(login.to_owned());
        }
    }
    accounts
}

// The Created list omits both closed issues and issues authored by others.
// Resolve only the unknown states and never infer completion from absence.
fn check_closures(
    known: &HashMap<&str, &Value>,
    open: &HashSet<String>,
    feed: &str,
    mut lookup: impl FnMut(&str, &[u64]) -> Result<Vec<Value>>,
) -> (HashMap<String, Value>, usize) {
    let mut missing = BTreeMap::<&str, Vec<u64>>::new();
    for (&id, &card) in known {
        if card["kind"] != "issue"
            || card["status"] == "done"
            || open.contains(id)
            || card["status"] == "todo"
                && card["created_feed"]
                    .as_str()
                    .is_some_and(|login| login != feed)
        {
            continue;
        }
        if let (Some(repo), Some(number)) = (card["repo"].as_str(), card["number"].as_u64())
            && id == format!("gh:{repo}#{number}")
        {
            missing.entry(repo).or_default().push(number);
        }
    }
    let mut closures = HashMap::new();
    let mut unchecked = 0;
    for (repo, mut numbers) in missing {
        numbers.sort_unstable();
        for chunk in numbers.chunks(github::LOOKUP_BATCH) {
            let mut pending: HashSet<_> = chunk.iter().copied().collect();
            // A private or deleted repository must not block the others.
            let Ok(rows) = lookup(repo, chunk) else {
                unchecked += chunk.len();
                continue;
            };
            for row in rows {
                let Some(n) = row["number"].as_u64() else {
                    continue;
                };
                if row["repo"] != repo
                    || row["kind"] != "issue"
                    || !matches!(row["state"].as_str(), Some("open" | "closed"))
                    || !pending.remove(&n)
                {
                    continue;
                }
                if row["state"] == "closed" {
                    let mut fields = json!({"status":"done"});
                    if let Some(at) = github::closed_at(&row) {
                        fields["closed_at"] = json!(at);
                    }
                    closures.insert(format!("gh:{repo}#{n}"), fields);
                }
            }
            unchecked += pending.len();
        }
    }
    (closures, unchecked)
}

#[derive(Default)]
struct AttachmentPrefetch {
    revision: Option<u64>,
    pc: Value,
    pending: HashSet<(String, u64)>,
    fetched: HashSet<String>,
}

impl AttachmentPrefetch {
    fn changes(&mut self, store: &Store, settings: &Value) -> Result<Option<Vec<Value>>> {
        let revision = Some(store.attachment_revision());
        let pc = json!({"node":settings["name"],"os":settings["os"],"node_id":settings["node_id"]});
        if self.revision == revision && self.pc == pc {
            return Ok(None);
        }
        let cards = store.attachment_candidates()?;
        self.revision = revision;
        self.pc = pc;
        Ok(Some(cards))
    }

    fn update(&mut self, cards: Vec<Value>) {
        self.pending.clear();
        for card in cards {
            let handoff = &card["handoff"];
            if card["approved"] != true
                || card["status"] == "done"
                || handoff.is_object() && handoff["approved"] != true
            {
                continue;
            }
            let mut to = if handoff.is_object() {
                handoff["to"].clone()
            } else {
                card["to"].clone()
            };
            if let Some(obj) = to.as_object_mut() {
                obj.remove("provider");
            }
            if !addressed(&to, &self.pc) {
                continue;
            }
            for a in card["attachments"].as_array().into_iter().flatten() {
                if let (Some(hash), Some(size)) = (a["hash"].as_str(), a["size"].as_u64())
                    && !self.fetched.contains(hash)
                {
                    self.pending.insert((hash.to_owned(), size));
                }
            }
        }
    }

    fn retry(&mut self, mut fetch: impl FnMut(&str, u64) -> Result<()>) {
        self.pending.retain(|(hash, size)| {
            if self.fetched.contains(hash) {
                return false;
            }
            if fetch(hash, *size).is_err() {
                return true;
            }
            self.fetched.insert(hash.clone());
            false
        });
    }
}

#[test]
fn idle_prefetch_skips_card_reads() -> Result<()> {
    let mut store = Store::open(std::path::Path::new(":memory:"), "one")?;
    let mut prefetch = AttachmentPrefetch::default();
    let mut settings = json!({"name":"Desk","node_id":"one","os":"windows"});
    let mut scans = 0;
    let mut poll = |store: &Store, settings: &Value| -> Result<()> {
        if let Some(cards) = prefetch.changes(store, settings)? {
            scans += 1;
            prefetch.update(cards);
        }
        prefetch.retry(|_, _| panic!("no attachments"));
        Ok(())
    };
    poll(&store, &settings)?;
    store.append("R1", json!({"op":"create","fields":{"kind":"request"}}))?;
    poll(&store, &settings)?;
    settings["language"] = json!("ja");
    for minute in 0..12 {
        let at = format!("2026-12-01T00:{minute:02}:00Z");
        store.append(
            "sync:org/repo",
            json!({"op":"github","fields":{"kind":"sync","last_sync":at},"at":at}),
        )?;
        poll(&store, &settings)?;
    }
    assert_eq!(scans, 1);
    Ok(())
}

#[test]
fn prefetch_retries_after_reconnect_without_reloading_cards() -> Result<()> {
    let mut store = Store::open(std::path::Path::new(":memory:"), "one")?;
    let mut peer = Store::open(std::path::Path::new(":memory:"), "two")?;
    let mut settings = json!({"name":"Desk","node_id":"one","os":"macos"});
    let mut prefetch = AttachmentPrefetch::default();
    let cards = prefetch.changes(&store, &settings)?.unwrap();
    prefetch.update(cards);
    peer.append(
        "R1",
        json!({"op":"create","fields":{
            "kind":"request","to":{"node":"one","provider":"codex"},
            "attachments":[{"hash":"file","size":4}]
        }}),
    )?;
    let delta = peer.delta(&store.summary()?)?;
    store.apply(delta.clone())?;
    let cards = prefetch.changes(&store, &settings)?.unwrap();
    prefetch.update(cards);
    let mut attempts = 0;
    prefetch.retry(|_, _| {
        attempts += 1;
        anyhow::bail!("offline")
    });
    store.apply(delta)?;
    let at = "2026-12-01T00:00:00Z";
    peer.append(
        "sync:org/repo",
        json!({"op":"github","fields":{"kind":"sync","last_sync":at},"at":at}),
    )?;
    store.apply(peer.delta(&store.summary()?)?)?;
    assert!(prefetch.changes(&store, &settings)?.is_none());
    prefetch.retry(|hash, size| {
        assert_eq!((hash, size), ("file", 4));
        attempts += 1;
        Ok(())
    });
    assert_eq!(attempts, 2);
    assert!(prefetch.pending.is_empty());
    store.append("R2", json!({"op":"create","fields":{"kind":"request"}}))?;
    assert!(prefetch.changes(&store, &settings)?.is_none());
    settings["name"] = json!("Other");
    let cards = prefetch.changes(&store, &settings)?.unwrap();
    prefetch.update(cards);
    prefetch.retry(|_, _| panic!("already fetched"));
    Ok(())
}

#[test]
fn prefetch_rechecks_shared_files_after_gap_fill_and_last_removal() -> Result<()> {
    let mut store = Store::open(std::path::Path::new(":memory:"), "one")?;
    let mut peer = Store::open(std::path::Path::new(":memory:"), "two")?;
    let settings = json!({"name":"Desk","node_id":"one","os":"macos"});
    let mut prefetch = AttachmentPrefetch::default();
    let initial = prefetch.changes(&store, &settings)?.unwrap();
    prefetch.update(initial);
    let request = json!({"op":"create","fields":{
        "kind":"request","to":{"node":"one"},"attachments":[{"hash":"shared","size":4}]
    }});
    peer.append("other", json!({"op":"create","fields":{"kind":"request"}}))?;
    peer.append("R1", request.clone())?;
    peer.append("R2", request)?;
    let batch = peer.delta(&store.summary()?)?;
    store.apply(json!([batch[1], batch[2]]))?;
    assert!(prefetch.changes(&store, &settings)?.is_none());
    store.apply(json!([batch[0]]))?;
    let cards = prefetch.changes(&store, &settings)?.unwrap();
    assert_eq!(cards.len(), 2);
    prefetch.update(cards);
    let mut attempts = 0;
    let mut retry = |hash: &str, size| {
        assert_eq!((hash, size), ("shared", 4));
        attempts += 1;
        anyhow::bail!("offline")
    };
    prefetch.retry(&mut retry);
    store.apply(batch)?;
    store.append("other", json!({"op":"patch","fields":{"title":"Updated"}}))?;
    assert!(prefetch.changes(&store, &settings)?.is_none());
    for (id, remaining) in [("R1", 1), ("R2", 0)] {
        store.append(id, json!({"op":"patch","fields":{"attachments":[]}}))?;
        let cards = prefetch.changes(&store, &settings)?.unwrap();
        assert_eq!(cards.len(), remaining);
        prefetch.update(cards);
        prefetch.retry(&mut retry);
    }
    assert_eq!(attempts, 2);
    assert!(prefetch.pending.is_empty());
    Ok(())
}

#[test]
fn prefetch_tracks_destination_approval_handoff_and_completion() -> Result<()> {
    let mut store = Store::open(std::path::Path::new(":memory:"), "one")?;
    let mut settings = json!({"name":"Desk","node_id":"one","os":"macos"});
    let mut prefetch = AttachmentPrefetch::default();
    let mut eligible = |store: &Store, settings: &Value| -> Result<bool> {
        if let Some(cards) = prefetch.changes(store, settings)? {
            prefetch.update(cards);
        }
        Ok(!prefetch.pending.is_empty())
    };
    let approve = |store: &mut Store| -> Result<()> {
        let card = store.get("R1")?.unwrap();
        store.append(
            "R1",
            json!({"op":"approve","approval_hash":card["approval_hash"]}),
        )
    };
    store.append(
        "R1",
        json!({"op":"create","fields":{
            "kind":"request","to":{"node":"Home","os":"macos"},
            "attachments":[{"hash":"file","size":4}]
        }}),
    )?;
    assert!(!eligible(&store, &settings)?);
    settings["name"] = json!("Home");
    assert!(eligible(&store, &settings)?);
    settings["os"] = json!("windows");
    assert!(!eligible(&store, &settings)?);
    settings["os"] = json!("macos");
    assert!(eligible(&store, &settings)?);
    store.append("R1", json!({"op":"patch","fields":{"to":{"node":"one"}}}))?;
    assert!(!eligible(&store, &settings)?);
    approve(&mut store)?;
    assert!(eligible(&store, &settings)?);
    store.append(
        "R1",
        json!({"op":"handoff","handoff":{"to":{"node":"two"},"approved":true}}),
    )?;
    assert!(!eligible(&store, &settings)?);
    store.append(
        "R1",
        json!({"op":"handoff","handoff":{"to":{"node":"one"},"approved":false}}),
    )?;
    assert!(!eligible(&store, &settings)?);
    approve(&mut store)?;
    assert!(eligible(&store, &settings)?);
    store.append("R1", json!({"op":"patch","fields":{"body":"changed"}}))?;
    assert!(!eligible(&store, &settings)?);
    approve(&mut store)?;
    assert!(eligible(&store, &settings)?);
    store.append("R1", json!({"op":"patch","fields":{"status":"done"}}))?;
    assert!(!eligible(&store, &settings)?);
    Ok(())
}

impl App {
    pub(super) fn refresh_sessions(&self, probe: &mut sessions::ProcessProbe<'_>) {
        let check = self.shared.lock().sessions.process_check();
        let gone = check.exited(probe);
        let mut s = self.shared.lock();
        for holder in s.sessions.finish_refresh(&gone) {
            if let Some(id) = holder["run_id"].as_str() {
                s.announced.remove(id);
                s.last_reply.retain(|(run, _), _| run != id);
            }
            if let Err(err) = s.expire(&holder) {
                s.errors.insert("sessions".into(), err.to_string());
            }
        }
    }

    pub(super) fn background(self: &Arc<Self>) {
        let app = self.clone();
        thread::spawn(move || {
            loop {
                app.refresh_sessions(&mut sessions::inspect);
                thread::sleep(Duration::from_secs(1));
            }
        });
        let app = self.clone();
        thread::spawn(move || {
            loop {
                let _ = app.refresh_repos();
                thread::sleep(Duration::from_secs(10));
            }
        });
        let app = self.clone();
        thread::spawn(move || {
            let mut prefetch = AttachmentPrefetch::default();
            loop {
                let changes = {
                    let s = app.shared.lock();
                    prefetch.changes(&s.store, &s.settings)
                };
                if let Ok(cards) = changes {
                    if let Some(cards) = cards {
                        prefetch.update(cards);
                    }
                    prefetch.retry(|hash, size| app.net().fetch(hash, size));
                }
                thread::sleep(Duration::from_secs(4));
            }
        });
    }

    pub(super) fn fetch(&self, a: &Value) -> Result<()> {
        self.net().fetch(
            a["hash"].as_str().context("Missing hash")?,
            a["size"].as_u64().context("Missing size")?,
        )
    }

    pub(super) fn refresh_issues(
        &self,
        fetch: impl FnOnce() -> Result<(String, Vec<Value>)>,
        lookup: impl FnMut(&str, &[u64]) -> Result<Vec<Value>>,
    ) -> Result<Value> {
        let _guard = self
            .refresh_lock
            .try_lock()
            .map_err(|_| anyhow::anyhow!("An issue refresh is already running"))?;
        // A search started before a claim was completed cannot prove that
        // the issue reopened. Release the lock before fetching any pages.
        let before = self.shared.lock().store.cards()?;
        let known: HashMap<_, _> = before
            .iter()
            .filter_map(|c| Some((c["id"].as_str()?, c)))
            .collect();
        let (login, issues) = fetch()?;
        ensure!(!login.trim().is_empty(), "Missing GitHub login");
        let feed = login.to_ascii_lowercase();
        let mut candidates = BTreeMap::new();
        let mut open = HashSet::new();
        for issue in issues {
            let repo = issue["repo"]
                .as_str()
                .context("Missing repository")?
                .to_ascii_lowercase();
            let number = issue["number"].as_u64().context("Missing issue number")?;
            let id = canonical(&format!("{repo}#{number}"))?;
            if issue["kind"] == "issue" && issue["state"] == "open" {
                open.insert(id.clone());
            }
            if github::unstarted(&issue) {
                candidates.insert(id, github_fields(&repo, number, &issue));
            }
        }

        let (mut closures, mut unchecked) = check_closures(&known, &open, &feed, lookup);
        let mut s = self.shared.lock();
        let at = now();
        let mut batch = vec![];
        let cursor = format!("sync:created:{}", s.settings["node_id"].as_str().unwrap());
        if s.store
            .get(&cursor)?
            .is_none_or(|c| c["created_feed"] != feed)
        {
            batch.push((
                cursor,
                json!({
                    "op":"github", "created_feed":feed, "fields":{"kind":"sync"}, "at":at
                }),
            ));
        }
        let mut ids = Vec::new();
        for (id, fields) in &candidates {
            if let Some(old) = s.store.get(id)? {
                if old["kind"] == "issue"
                    && old["status"] == "done"
                    && old["created_feed"] == feed
                    && old["holder"].is_null()
                    && known.get(id.as_str()).copied() == Some(&old)
                {
                    let mut reopened = fields.clone();
                    reopened["status"] = json!("todo");
                    batch.push((
                        id.clone(),
                        json!({
                            "op":"github","fields":reopened,"created_feed":feed,"at":at,
                            "base":generation(&old),"reopen":old["updated_at"]
                        }),
                    ));
                    ids.push(id);
                    continue;
                }
                if old["kind"] != "issue"
                    || old["status"] != "todo"
                    || !old["holder"].is_null()
                    || !old["pr"].is_null()
                {
                    continue;
                }
                // Include matching monitored issues in the result, but leave
                // their lifetime and metadata to the repository refresh.
                if old["created_feed"].is_null() {
                    ids.push(id);
                    continue;
                }
                if old["created_feed"] != feed {
                    continue;
                }
                if old["created_hidden"] != true
                    && fields
                        .as_object()
                        .unwrap()
                        .iter()
                        .all(|(k, v)| old[k] == *v)
                {
                    ids.push(id);
                    continue;
                }
            }
            ids.push(id);
            batch.push((
                id.clone(),
                json!({
                    "op":"github","fields":fields,"created_feed":feed,"at":at
                }),
            ));
        }
        let mut closed = 0;
        for (id, card) in known {
            if let Some(fields) = closures.remove(id) {
                if s.store.get(id)?.as_ref() == Some(card) {
                    batch.push((id.to_owned(), json!({
                        "op":"github","fields":fields,"at":at,
                        "base":generation(card),"owner":card["stamp"],"close_issue":card["updated_at"]
                    })));
                    closed += 1;
                } else {
                    unchecked += 1;
                }
                continue;
            }
            if card["kind"] == "issue"
                && card["created_feed"] == feed
                && card["status"] == "todo"
                && card["created_hidden"] != true
                && !candidates.contains_key(id)
                && s.store.get(id)?.as_ref() == Some(card)
            {
                // An issue absent from the list may have become inaccessible.
                // Hide it without inferring closure or destroying its history.
                batch.push((
                    id.to_owned(),
                    json!({
                        "op":"github","created_feed":feed,"hidden":true,"at":at
                    }),
                ));
            }
        }
        if !batch.is_empty() {
            s.store.append_many(batch)?;
            drop(s);
            self.net().notify();
        }
        Ok(json!({"ok":true,"login":login,"created_ids":ids,"closed":closed,"unchecked":unchecked}))
    }

    fn refresh_repos(&self) -> Result<()> {
        if !self.github.is_connected() {
            return Ok(());
        }
        let repos: Vec<String> =
            serde_json::from_value(self.shared.lock().settings["repos"].clone())?;
        let mut errors = vec![];
        for repo in repos {
            let repo = repo.to_lowercase();
            let outcome = self.github.with_client(|client| {
                self.refresh_repo(&repo, |numbers| client.refresh(&repo, numbers))
            });
            let mut s = self.shared.lock();
            if let Err(e) = outcome {
                let text = format!("{repo}: {e:#}");
                s.errors.insert(repo, text.clone());
                errors.push(text);
            } else {
                s.errors.remove(&repo);
            }
        }
        ensure!(errors.is_empty(), "{}", errors.join("\n"));
        Ok(())
    }

    pub(super) fn refresh_repo(
        &self,
        repo: &str,
        fetch: impl FnOnce(&[u64]) -> Result<Vec<Value>>,
    ) -> Result<()> {
        validate_repo(repo)?;
        let cursor = format!("sync:{repo}");
        let known = {
            let s = self.shared.lock();
            if s.store
                .get(&cursor)?
                .and_then(|v| v["last_sync"].as_str()?.parse::<DateTime<Utc>>().ok())
                .is_some_and(|t| (Utc::now() - t).num_seconds() < 290)
            {
                return Ok(());
            }
            s.store
                .repo_cards(repo, false)?
                .into_iter()
                .filter_map(|c| Some((c["number"].as_u64()?, c)))
                .collect::<HashMap<_, _>>()
        };
        // The open list contains only issues. Older versions marked closed PRs
        // done without recording a merge, so recheck them by number as well.
        let tracked = known
            .iter()
            .filter(|(_, c)| c["status"] != "done" || c["kind"] == "pr" && c["merged"] != true)
            .map(|(&n, _)| n)
            .collect::<Vec<_>>();
        let results = fetch(&tracked)?;
        let mut batch = vec![];
        let at = now();
        let mut s = self.shared.lock();
        for data in results {
            let n = data["number"].as_u64().context("Missing number")?;
            let id = format!("gh:{repo}#{n}");
            let mut fields = github_fields(repo, n, &data);
            if let Some(old) = s.store.get(&id)? {
                // A CLI may have linked a PR while the GitHub request was in flight.
                if known.get(&n) != Some(&old) {
                    continue;
                }
                if old["status"] == "done"
                    && (data["state"] == "open"
                        || data["kind"] == "pr" && data["state"] == "closed")
                {
                    fields["status"] = json!("todo");
                }
                if old["created_feed"].is_null()
                    && fields
                        .as_object()
                        .unwrap()
                        .iter()
                        .all(|(k, v)| old[k] == *v)
                {
                    continue;
                }
            }
            batch.push((id, json!({"op":"github","at":at,"fields":fields})));
        }
        batch.push((
            cursor,
            json!({"op":"github","fields":{"kind":"sync","last_sync":at},"at":at}),
        ));
        s.store.append_many(batch)?;
        drop(s);
        self.net().notify();
        Ok(())
    }
}
