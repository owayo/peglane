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
    let pr = data["kind"] == "pr";
    let page = if pr { "pull" } else { "issues" };
    let mut fields = json!({
        "kind":if pr {"pr"} else {"issue"},"repo":repo,"number":number,
        "title":data["title"].as_str().map(str::to_owned).unwrap_or_else(||format!("{repo}#{number}")),
        "url":format!("https://github.com/{repo}/{page}/{number}"),
        "labels":data["labels"],"assignees":data["assignees"],
        "pr":data["pr"].as_u64(),"pr_repo":data["pr_repo"],
    });
    if matches!(data["state"].as_str(), Some("closed" | "merged")) {
        fields["status"] = json!("done");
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

impl App {
    pub(super) fn background(self: &Arc<Self>) {
        let app = self.clone();
        thread::spawn(move || {
            loop {
                {
                    let mut s = app.shared.lock();
                    for holder in s.sessions.refresh() {
                        if let Some(id) = holder["run_id"].as_str() {
                            s.announced.remove(id);
                            s.last_reply.retain(|(run, _), _| run != id);
                        }
                        if let Err(err) = s.expire(&holder) {
                            s.errors.insert("sessions".into(), err.to_string());
                        }
                    }
                }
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
            let mut fetched = HashSet::new();
            loop {
                let (settings, cards) = {
                    let s = app.shared.lock();
                    (s.settings.clone(), s.store.cards().unwrap_or_default())
                };
                let pc = json!({"node":settings["name"],"os":settings["os"],"node_id":settings["node_id"]});
                for c in cards {
                    if c["approved"] != true
                        || c["status"] == "done"
                        || c["handoff"].is_object() && c["handoff"]["approved"] != true
                    {
                        continue;
                    }
                    let mut to = if c["handoff"].is_object() {
                        c["handoff"]["to"].clone()
                    } else {
                        c["to"].clone()
                    };
                    if let Some(obj) = to.as_object_mut() {
                        obj.remove("provider");
                    }
                    if !addressed(&to, &pc) {
                        continue;
                    }
                    for a in c["attachments"].as_array().into_iter().flatten() {
                        let Some(hash) = a["hash"].as_str() else {
                            continue;
                        };
                        if !fetched.contains(hash) && app.fetch(a).is_ok() {
                            fetched.insert(hash.to_owned());
                        }
                    }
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

    pub(super) fn refresh_created(
        &self,
        fetch: impl FnOnce() -> Result<(String, Vec<Value>)>,
    ) -> Result<Value> {
        let _guard = self
            .refresh_lock
            .try_lock()
            .map_err(|_| anyhow::anyhow!("An issue refresh is already running"))?;
        // No DB lock or state changes until all pages have been read. The
        // account selection and list changes are committed together below.
        let (login, issues) = fetch()?;
        ensure!(!login.trim().is_empty(), "Missing GitHub login");
        let feed = login.to_ascii_lowercase();
        let mut candidates = BTreeMap::new();
        for issue in issues {
            if github::unstarted(&issue) {
                let repo = issue["repo"]
                    .as_str()
                    .context("Missing repository")?
                    .to_ascii_lowercase();
                let number = issue["number"].as_u64().context("Missing issue number")?;
                let id = canonical(&format!("{repo}#{number}"))?;
                candidates.insert(id, github_fields(&repo, number, &issue));
            }
        }
        let mut s = self.shared.lock();
        let current = s.store.cards()?;
        let known: HashMap<_, _> = current
            .iter()
            .filter_map(|c| Some((c["id"].as_str()?, c)))
            .collect();
        let at = now();
        let mut batch = vec![];
        let cursor = format!("sync:created:{}", s.settings["node_id"].as_str().unwrap());
        if known
            .get(cursor.as_str())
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
            if let Some(old) = known.get(id.as_str()) {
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
        for (id, card) in known {
            if card["kind"] == "issue"
                && card["created_feed"] == feed
                && card["status"] == "todo"
                && card["created_hidden"] != true
                && !candidates.contains_key(id)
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
        Ok(json!({"ok":true,"login":login,"created_ids":ids}))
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
            let outcome = self
                .github
                .with_client(|client| self.refresh_repo(&repo, client));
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

    fn refresh_repo(&self, repo: &str, client: &github::Client) -> Result<()> {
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
                .cards()?
                .into_iter()
                .filter(|c| c["repo"] == repo)
                .filter_map(|c| Some((c["number"].as_u64()?, c)))
                .collect::<HashMap<_, _>>()
        };
        let open = known
            .iter()
            .filter(|(_, c)| c["status"] != "done")
            .map(|(&n, _)| n)
            .collect::<Vec<_>>();
        let results = client.refresh(repo, &open)?;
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
                if old["status"] == "done" && data["state"] == "open" {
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
