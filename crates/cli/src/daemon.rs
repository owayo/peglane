mod config;
mod coordination;
mod sync;
mod tasks;
#[cfg(test)]
mod tests;

use crate::{
    agents::{self, Agent},
    github, home,
    ipc::{self, StatusStage, StatusTrace},
    sessions::{self, Sessions},
    setup, skill,
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use peglane_core::{
    Arbiter, Ballots, Stamp, Store, addressed, canonical, display, generation, github_id, now,
    same, visible,
};
use peglane_net::{Handler, Network, Peer};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File},
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, RwLock, TryLockError},
    thread,
    time::{Duration, Instant},
};

pub(crate) fn saved_agent_folders() -> Result<Value> {
    Ok(config::read(&home()?)?["agent_folders"].take())
}

const DONE_RETENTION: chrono::Duration = chrono::Duration::days(30);

// The store revision covers local writes and replicated cards. Presence and the
// 30-day retention boundary can change visible cards without a write.
struct CardVersion {
    id: String,
    compact: bool,
    revision: u64,
    node_id: Value,
    // One identity and its live display fields per distinct visible holder.
    holders: HashSet<Value>,
    created: DateTime<Utc>,
    expires: DateTime<Utc>,
}

type Replies = HashMap<String, Value>;

struct State {
    store: Store,
    card_version: Option<CardVersion>,
    observed: HashMap<String, (u64, Value)>,
    #[cfg(test)]
    snapshot_reads: usize,
    ballots: Ballots,
    sessions: Sessions,
    remote: HashMap<String, Vec<Value>>,
    announced: HashMap<String, HashSet<String>>,
    last_reply: HashMap<String, Arc<Mutex<Replies>>>,
    settings: Value,
    paused: bool,
    errors: HashMap<String, String>,
}

struct Shared(Mutex<State>);
impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A blocked writer must not make a check look like an empty board or an
    /// available claim. Only short observations have this wait limit.
    fn request_lock(&self, method: &str) -> Result<MutexGuard<'_, State>> {
        if !matches!(method, "whoami" | "board_list" | "inbox" | "task_verify") {
            return Ok(self.lock());
        }
        bounded_lock(&self.0)
    }
}

fn bounded_lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>> {
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut backoff = Duration::from_millis(1);
    loop {
        match mutex.try_lock() {
            Ok(state) => return Ok(state),
            Err(TryLockError::Poisoned(e)) => return Ok(e.into_inner()),
            Err(TryLockError::WouldBlock) => {}
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            bail!("Board state is busy. Ownership is unknown. Retry before proceeding.");
        };
        thread::sleep(backoff.min(remaining));
        backoff = (backoff * 2).min(Duration::from_millis(16));
    }
}

struct App {
    ancestry: sessions::McpAncestry,
    home: PathBuf,
    github: github::Account,
    shared: Arc<Shared>,
    network: Arc<RwLock<Arc<Network>>>,
    stop_reads: Arc<StopReads>,
    refresh_lock: Mutex<()>,
}

fn is_reply(entry: &Value) -> bool {
    matches!(entry["op"].as_str(), Some("patch" | "comment"))
        && entry["note"]
            .as_str()
            .is_some_and(|note| !note.trim().is_empty())
}

// Keep the exact JSON equality used by same(), including a missing provider.
type SessionKey<'a> = (&'a Value, &'a Value, &'a str);
type SessionIndex<'a> = HashMap<SessionKey<'a>, &'a Value>;

fn session_key(session: &Value) -> Option<SessionKey<'_>> {
    Some((
        &session["node_id"],
        &session["provider"],
        session["session"].as_str()?,
    ))
}

fn index_sessions<'a>(sessions: impl Iterator<Item = &'a Value>) -> SessionIndex<'a> {
    let mut index = HashMap::new();
    for session in sessions {
        if let Some(key) = session_key(session) {
            // Preserve the first match in local run order or the peer's original order.
            index.entry(key).or_insert(session);
        }
    }
    index
}

// Keep each peer's presence scoped to its sender, even for inconsistent remote rows.
struct HolderSessions<'a> {
    local: &'a Value,
    sessions: &'a [Value],
    remote: &'a HashMap<String, Vec<Value>>,
    nodes: HashMap<&'a str, Option<SessionIndex<'a>>>,
}

impl<'a> HolderSessions<'a> {
    fn new(
        local: &'a Value,
        sessions: &'a [Value],
        remote: &'a HashMap<String, Vec<Value>>,
        peers: &'a [Peer],
    ) -> Self {
        let nodes = peers
            .iter()
            .filter(|p| p.online)
            .map(|p| p.node_id.as_str())
            .chain(local.as_str())
            .map(|id| (id, None))
            .collect();
        Self {
            local,
            sessions,
            remote,
            nodes,
        }
    }

    fn presence(&mut self, holder: &Value) -> HolderPresence<'a> {
        let id = holder["node_id"].as_str().unwrap_or_default();
        let Some(node) = self.nodes.get_mut(id) else {
            return HolderPresence::Offline;
        };
        let index = node.get_or_insert_with(|| {
            if self.local == id {
                index_sessions(self.sessions.iter())
            } else {
                index_sessions(self.remote.get(id).into_iter().flatten())
            }
        });
        let current = session_key(holder).and_then(|key| index.get(&key).copied());
        HolderPresence::Online(current)
    }
}

enum HolderPresence<'a> {
    Offline,
    Online(Option<&'a Value>),
}

impl HolderPresence<'_> {
    fn show(&self, holder: &mut Value) {
        match self {
            Self::Offline => holder["state"] = json!("offline"),
            Self::Online(current) => show_session(holder, *current),
        }
    }

    fn projection(&self, holder: &Value) -> Value {
        // Never carry over fields from an earlier match when a session ends.
        let mut display = peglane_core::session_identity(holder);
        self.show(&mut display);
        display
    }
}

impl CardVersion {
    fn presence_matches(
        &self,
        local: &[Value],
        remote: &HashMap<String, Vec<Value>>,
        peers: &[Peer],
    ) -> bool {
        let mut live = HolderSessions::new(&self.node_id, local, remote, peers);
        self.holders
            .iter()
            .all(|h| live.presence(h).projection(h) == *h)
    }
}

fn show_session(holder: &mut Value, current: Option<&Value>) {
    if let Some(current) = current {
        for field in ["state", "node", "branch", "account", "display_name"] {
            holder[field] = current[field].clone();
        }
    } else {
        holder["state"] = json!("interrupted");
    }
}

impl State {
    fn sync_revision(&self) -> (u64, u64) {
        (self.sessions.revision(), self.store.card_revision())
    }

    fn lookup(&self, id: &str) -> Result<Value> {
        if let Some(c) = self.store.get(id)? {
            return Ok(c);
        }
        if id.starts_with("gh:") {
            for c in self.store.pr_candidates(id, false)? {
                if c["pr"].as_u64().is_some_and(|pr| github_id(&c, pr) == id) {
                    return Ok(c);
                }
            }
        }
        Ok(Value::Null)
    }

    fn card(&self, p: &Value) -> Result<Value> {
        let id = canonical(p["card"].as_str().context("Expected card ID")?)?;
        let c = self.lookup(&id)?;
        ensure!(!c.is_null(), "Card not found");
        Ok(c)
    }

    fn write(&mut self, c: &Value, actor: &Value, mut a: Value) -> Result<Value> {
        let id = c["id"].as_str().context("Missing card ID")?;
        a["at"] = json!(now());
        a["author"] = json!(display(actor));
        if is_reply(&a) {
            a["author_id"] = peglane_core::session_identity(actor);
        }
        a["base"] = json!(generation(c));
        a["owner"] = c["stamp"].clone();
        self.store.append(id, a)?;
        self.store.get(id)?.context("Card not found")
    }

    /// Use ephemeral presence for activity, and durable events only for run
    /// transitions. An offline peer is not evidence that a process has exited.
    fn decorate(&self, c: &mut Value, peers: &[Peer]) {
        if !c["holder"].is_object() {
            return;
        }
        let h = &mut c["holder"];
        let id = h["node_id"].as_str().unwrap_or_default();
        let current = if self.settings["node_id"] == id {
            self.sessions.iter().find(|s| same(s, h))
        } else if peers.iter().any(|p| p.online && p.node_id == id) {
            self.remote
                .get(id)
                .into_iter()
                .flatten()
                .find(|s| same(s, h))
        } else {
            h["state"] = json!("offline");
            return;
        };
        show_session(h, current);
    }

    fn observe_run(&mut self, h: &Value) -> Result<()> {
        if h["state"] == "interrupted" {
            if h["node_id"] == self.settings["node_id"]
                && let Some(id) = h["run_id"].as_str()
            {
                self.store.end_run(id)?;
                self.observed.remove(id);
            }
            return Ok(());
        }
        // A delayed replay can change a claim without a new hook. Only reuse
        // an observation while both the board and this actor are unchanged.
        let run = h["run_id"].as_str();
        let revision = self.store.card_revision();
        if let Some((seen, actor)) = run.and_then(|id| self.observed.get(id))
            && *seen == revision
            && actor == h
        {
            return Ok(());
        }
        for c in self.store.rebind_candidates(h)? {
            if h["node_id"] == self.settings["node_id"] && peglane_core::can_rebind_creator(&c, h) {
                self.store.append(
                    c["id"].as_str().context("Missing card ID")?,
                    json!({"op":"rebind_creator", "creator":{
                        "node_id":h["node_id"], "provider":h["provider"],
                        "run_id":h["run_id"], "session":h["session"]
                    }}),
                )?;
            }
            // The peer's winning claim may arrive before our first hook.
            // Record this rebind against our own proposal, never the winner.
            if c["conflict"] == true
                && h["node_id"] == self.settings["node_id"]
                && let Some(others) = c["other_claimants"].as_array()
                && let Some(other) = others
                    .iter()
                    .find(|other| peglane_core::can_rebind_claimant(other, h))
            {
                self.store.append(
                    c["id"].as_str().context("Missing card ID")?,
                    json!({"op":"rebind", "holder":h, "base":generation(&c), "owner":other["stamp"],
                           "at":now(), "author":display(h)}),
                )?;
            }
            let old = &c["holder"];
            if old["node_id"] != self.settings["node_id"] || old.is_null() {
                continue;
            }
            let provisional = old["session"] == old["run_id"] || old["state"] == "starting";
            if (same(h, old) && h["run_id"] != old["run_id"] && h["state"] != "interrupted")
                || (h["run_id"] == old["run_id"]
                    && provisional
                    && (old["session"] != h["session"] || old["state"] == "starting"))
            {
                self.write(&c, h, json!({"op":"rebind","holder":h}))?;
            }
        }
        if let Some(id) = run
            && revision == self.store.card_revision()
        {
            // Bound memory even if processes disappear without a SessionEnd.
            if self.observed.len() >= 128 {
                self.observed.clear();
            }
            self.observed.insert(id.to_owned(), (revision, h.clone()));
        }
        Ok(())
    }

    fn expire(&mut self, h: &Value) -> Result<()> {
        let Some(run_id) = h["run_id"].as_str() else {
            return Ok(());
        };
        for c in self.store.starting_cards(run_id)? {
            let stamp = self.store.stamp();
            self.write(
                &c,
                h,
                json!({"op":"cancel","note":"Launch cancelled","stamp":stamp}),
            )?;
        }
        Ok(())
    }
}

impl App {
    fn net(&self) -> Arc<Network> {
        self.network.read().unwrap().clone()
    }

    fn configure(&self, patch: &Value) -> Result<Value> {
        let mut net = self.network.write().unwrap();
        let old = self.shared.lock().settings.clone();
        let next = config::update(&old, patch)?;
        let cfg = config::network(&self.home, &next)?;
        if cfg == config::network(&self.home, &old)? {
            config::save(&self.home, &next)?;
            self.shared.lock().settings = next;
            return Ok(json!({"ok":true}));
        }
        let was_paused = self.shared.lock().paused;
        net.shutdown();
        let replacement = Network::start(cfg, self.shared.clone()).and_then(|replacement| {
            config::save(&self.home, &next)?;
            Ok(replacement)
        });
        match replacement {
            Ok(replacement) => {
                let mut state = self.shared.lock();
                state.remote.clear();
                state.settings = next;
                *net = Arc::new(replacement);
                net.set_paused(was_paused);
                Ok(json!({"ok":true}))
            }
            Err(err) => {
                *net = Arc::new(Network::start(
                    config::network(&self.home, &old)?,
                    self.shared.clone(),
                )?);
                net.set_paused(was_paused);
                Err(err)
            }
        }
    }

    fn set_agent_folder(&self, p: &Value) -> Result<Value> {
        let agent = Agent::from_provider(p["provider"].as_str().context("Missing provider")?)?;
        // 設定変更と直列化し、同期の再起動やグループ参加は行わない。
        let _guard = self.network.write().unwrap();
        let mut next = self.shared.lock().settings.clone();
        let saved = &mut next["agent_folders"][agent.provider()];
        *saved = agents::edit_folders(agent, saved, p, &self.home)?;
        config::save(&self.home, &next)?;
        self.shared.lock().settings = next;
        Ok(json!({"ok":true}))
    }

    fn snapshot(&self, method: &str, p: &Value, actor: &Value) -> Result<Value> {
        self.snapshot_traced(method, p, actor, &StatusTrace::default())
    }

    fn snapshot_traced(
        &self,
        method: &str,
        p: &Value,
        actor: &Value,
        trace: &StatusTrace,
    ) -> Result<Value> {
        self.snapshot_with(method, p, actor, trace, || {})
    }

    fn snapshot_with(
        &self,
        method: &str,
        p: &Value,
        actor: &Value,
        trace: &StatusTrace,
        after_pin: impl FnOnce(),
    ) -> Result<Value> {
        trace.mark(StatusStage::ReadingPeers);
        let net = self.net();
        let peers = net.peers();
        let mut warnings = net.warnings();
        trace.mark(StatusStage::WaitingForSnapshot);
        // Wait for another inbox of the same run outside the board lock.
        // Ending a run detaches its map, including any late marks.
        let replies = if method == "inbox" {
            let run = actor["run_id"].as_str().unwrap_or_default();
            Some(
                self.shared
                    .request_lock(method)?
                    .last_reply
                    .entry(run.to_owned())
                    .or_default()
                    .clone(),
            )
        } else {
            None
        };
        let mut unread = replies.as_deref().map(bounded_lock).transpose()?;
        let mut s = self.shared.request_lock(method)?;
        trace.mark(StatusStage::SnapshotLocked);
        warnings.extend(s.errors.values().cloned());
        if method == "whoami" {
            return Ok(
                json!({"ok":true,"session":actor,"peers":peers,"port":net.port(),"warnings":warnings,"paused":s.paused}),
            );
        }
        if method == "hook"
            && !matches!(
                p["event"].as_str(),
                Some("SessionStart" | "UserPromptSubmit")
            )
        {
            let run = actor["run_id"].as_str().context("Missing run")?;
            if p["event"] == "SessionEnd" {
                s.announced.remove(run);
                s.last_reply.remove(run);
            }
            return Ok(json!({"ok":true,"requests":[]}));
        }
        if method == "hook" {
            return s.hook(p, actor, Utc::now());
        }
        let mut board = s.prepare_board(method, p, actor, &peers, Utc::now())?;
        if method == "snapshot" {
            board.result["settings"] = s.settings.clone();
            board.result["peers"] = json!(peers);
            board.result["paused"] = json!(s.paused);
            board.result["warnings"] = json!(warnings);
        }
        drop(s);
        after_pin();
        let (mut result, version) = board.read(unread.as_deref_mut())?;
        if let Some(version) = version {
            self.shared.lock().remember(version);
        }
        if method == "snapshot" {
            result["github"] = self.github.status();
            let folders = result["settings"]
                .as_object_mut()
                .unwrap()
                .remove("agent_folders")
                .unwrap_or_default();
            result["local_agents"] = agents::snapshot(&folders);
        }
        Ok(result)
    }
}

/// Pagination follows the store's ID order. Count visible matches across all
/// pages, including recent completions omitted from the default listing.
struct BoardPage<'a> {
    after: &'a str,
    limit: usize,
    include_done: bool,
    counts: Value,
    more: bool,
}

impl<'a> BoardPage<'a> {
    fn new(args: &'a Value) -> Result<Self> {
        let limit = match args.get("limit") {
            Some(n) => n
                .as_u64()
                .filter(|n| (1..=100).contains(n))
                .context("Expected a limit from 1 to 100")?,
            None => 50,
        };
        let after = match args.get("after") {
            Some(id) => id
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .context("Expected a card ID")?,
            None => "",
        };
        Ok(Self {
            after,
            limit: limit as usize,
            include_done: args["column"] == "done",
            counts: json!({"todo":0,"doing":0,"review":0,"done":0}),
            more: false,
        })
    }

    fn includes(&mut self, card: &Value, returned: usize) -> bool {
        if let Some(column) = card["status"].as_str()
            && let Some(n) = self.counts.get_mut(column)
        {
            *n = json!(n.as_u64().unwrap() + 1);
        }
        if (!self.include_done && card["status"] == "done")
            || card["id"].as_str().unwrap_or_default() <= self.after
        {
            return false;
        }
        if returned == self.limit {
            self.more = true;
            return false;
        }
        true
    }
}

// Only project cards after visible() has removed pending handoff attachments.
fn list_card(mut card: Value) -> Value {
    let count = |v: &Value| v.as_array().map_or(0, Vec::len);
    card["thread_count"] = json!(count(&card["thread"]));
    card["attachment_count"] = json!(count(&card["attachments"]));
    card["conflict"] = json!(card["conflict"] == true);
    if let Some(holder) = card["holder"].as_object_mut() {
        holder.retain(|k, _| {
            matches!(
                k.as_str(),
                "node" | "node_id" | "provider" | "session" | "state" | "branch" | "display_name"
            )
        });
    }
    card.as_object_mut().unwrap().retain(|k, _| {
        matches!(
            k.as_str(),
            "id" | "kind"
                | "status"
                | "title"
                | "repo"
                | "number"
                | "url"
                | "labels"
                | "pr"
                | "pr_repo"
                | "generation"
                | "updated_at"
                | "mine"
                | "approved"
                | "conflict"
                | "pr_conflict"
                | "to"
                | "holder"
                | "thread_count"
                | "attachment_count"
        )
    });
    card
}

// Capture the live data at the same instant as the WAL read. A desktop
// cache hit needs neither a connection nor a copy of remote presence.
struct BoardRead<'a> {
    result: Value,
    data: Option<(peglane_core::BoardSnapshot, BoardData<'a>)>,
}

struct BoardData<'a> {
    method: &'a str,
    p: &'a Value,
    actor: &'a Value,
    peers: &'a [Peer],
    now: DateTime<Utc>,
    node_id: Value,
    sessions: Vec<Value>,
    remote: HashMap<String, Vec<Value>>,
    next_version: Option<CardVersion>,
    page: Option<BoardPage<'a>>,
}

fn retained(
    c: &Value,
    feeds: &HashSet<String>,
    now: DateTime<Utc>,
    next_version: Option<&mut CardVersion>,
) -> bool {
    if c["kind"] == "sync"
        || c["status"] == "todo"
            && c["created_feed"]
                .as_str()
                .is_some_and(|login| c["created_hidden"] == true || !feeds.contains(login))
    {
        return false;
    }
    if c["status"] == "done"
        && let Some(expires) = c["updated_at"]
            .as_str()
            .and_then(|t| t.parse::<DateTime<Utc>>().ok())
            .and_then(|t| t.checked_add_signed(DONE_RETENTION))
    {
        if now > expires {
            return false;
        }
        if let Some(version) = next_version {
            version.expires = version.expires.min(expires);
        }
    }

    true
}

impl State {
    fn hook(&mut self, p: &Value, actor: &Value, now: DateTime<Utc>) -> Result<Value> {
        let run = actor["run_id"].as_str().context("Missing run")?;
        let stored = self.store.hook_candidates(actor)?;
        let feeds = sync::created_feeds(&stored, self.settings["node_id"].as_str().unwrap());
        let cards: Vec<_> = stored
            .into_iter()
            .filter(|c| retained(c, &feeds, now, None))
            .filter_map(|c| visible(c, actor))
            .collect();
        let seen = self.announced.entry(run.into()).or_default();
        if p["event"] == "SessionStart" {
            seen.clear();
        }
        let ids: Vec<_> = cards
            .iter()
            .filter(|c| {
                c["kind"] == "request"
                    && c["status"] == "todo"
                    && c["approved"] == true
                    && addressed(&c["to"], actor)
            })
            .filter_map(|c| c["id"].as_str())
            .filter(|id| seen.insert((*id).to_owned()))
            .collect();
        let conflict = cards.iter().any(|c| peglane_core::in_conflict(c, actor));
        Ok(json!({"ok":true,"requests":ids,"conflict":conflict}))
    }

    fn remember(&mut self, version: CardVersion) {
        // Presence and expiry are revalidated on every cache hit.
        if version.revision == self.store.card_revision() {
            self.card_version = Some(version);
        }
    }

    fn prepare_board<'a>(
        &mut self,
        method: &'a str,
        p: &'a Value,
        actor: &'a Value,
        peers: &'a [Peer],
        now: DateTime<Utc>,
    ) -> Result<BoardRead<'a>> {
        let desktop = method == "snapshot";
        let mut result = json!({"ok":true,"external_input":true});
        let mut next_version = None;
        if desktop {
            let mut sessions = self.sessions.list();
            let mut unchanged = false;
            let compact = p["compact"] == true;
            // Filtered requests must never populate or hit the unfiltered cache.
            if p.as_object().is_some_and(|args| {
                args.keys()
                    .all(|k| matches!(k.as_str(), "cards_version" | "compact"))
            }) {
                let revision = self.store.card_revision();
                let previous = self.card_version.as_ref().filter(|v| {
                    v.revision == revision
                        && v.compact == compact
                        && v.node_id == self.settings["node_id"]
                        && (v.created..=v.expires).contains(&now)
                        && v.presence_matches(&sessions, &self.remote, peers)
                });
                if let Some(v) = previous {
                    result["cards_version"] = json!(v.id);
                    unchanged = p["cards_version"] == v.id;
                } else {
                    let id = uuid::Uuid::new_v4().to_string();
                    result["cards_version"] = json!(id);
                    next_version = Some(CardVersion {
                        id,
                        compact,
                        revision,
                        node_id: self.settings["node_id"].clone(),
                        holders: HashSet::new(),
                        created: now,
                        expires: DateTime::<Utc>::MAX_UTC,
                    });
                }
            }
            for peer in peers.iter().filter(|p| p.online) {
                if let Some(live) = self.remote.get(&peer.node_id) {
                    sessions.extend_from_slice(live);
                }
            }
            result["sessions"] = Value::Array(sessions);
            if unchanged {
                return Ok(BoardRead { result, data: None });
            }
        }

        let page = (method == "board_list")
            .then(|| BoardPage::new(p))
            .transpose()?;
        #[cfg(test)]
        if desktop {
            self.snapshot_reads += 1;
        }
        Ok(BoardRead {
            result,
            data: Some((
                self.store.board_snapshot()?,
                BoardData {
                    method,
                    p,
                    actor,
                    peers,
                    now,
                    node_id: self.settings["node_id"].clone(),
                    sessions: self.sessions.list(),
                    remote: self.remote.clone(),
                    next_version,
                    page,
                },
            )),
        })
    }
}

impl BoardData<'_> {
    fn candidates(&mut self, reader: peglane_core::BoardSnapshot) -> Result<Vec<Value>> {
        if let Some(page) = &mut self.page
            && !self.p["repo"].is_string()
            && !self.p["column"].is_string()
            && self.p["mine"] != true
            && self.p["to_me"] != true
        {
            let rows = reader.page_candidates(self.now - DONE_RETENTION, page.after, page.limit)?;
            for (status, count) in rows.omitted {
                if let Some(n) = page.counts.get_mut(&status) {
                    *n = json!(count);
                }
            }
            return Ok(rows.cards);
        }
        reader.cards(
            self.actor,
            self.p,
            self.method == "inbox",
            self.now - DONE_RETENTION,
            self.method == "snapshot" && self.p["compact"] == true,
        )
    }
}

impl BoardRead<'_> {
    fn read(self, mut unread: Option<&mut Replies>) -> Result<(Value, Option<CardVersion>)> {
        let mut result = self.result;
        let Some((reader, mut data)) = self.data else {
            return Ok((result, None));
        };
        let stored = data.candidates(reader)?;
        let BoardData {
            method,
            p,
            actor,
            peers,
            now,
            node_id,
            sessions,
            remote,
            mut next_version,
            mut page,
        } = data;
        let desktop = method == "snapshot";
        let feeds = sync::created_feeds(&stored, node_id.as_str().unwrap());
        let mut holders = None;
        let mut cards = vec![];
        for mut c in stored {
            if !retained(&c, &feeds, now, next_version.as_mut()) {
                continue;
            }
            if !desktop {
                let Some(filtered) = visible(c, actor) else {
                    continue;
                };
                c = filtered;
            } else {
                peglane_core::coordination::hide(&mut c);
            }
            let mine = same(actor, &c["holder"]);
            let mine_to = addressed(&c["to"], actor);
            if p["repo"].as_str().is_some_and(|repo| {
                !c["repo"]
                    .as_str()
                    .unwrap_or_default()
                    .eq_ignore_ascii_case(repo)
            }) || p["column"]
                .as_str()
                .is_some_and(|column| c["status"] != column)
                || p["mine"] == true && !mine
                || p["to_me"] == true && !mine_to
            {
                continue;
            }
            if let Some(page) = &mut page
                && !page.includes(&c, cards.len())
            {
                continue;
            }
            if let Some(replies) = unread.as_deref_mut() {
                if mine && c["pr_conflict"] == true {
                    c["coordinate_pr"] = json!(peglane_core::coordination::linked_pr(&c));
                }
                let incoming = c["kind"] == "request"
                    && c["approved"] == true
                    && c["status"] == "todo"
                    && mine_to;
                let handoff =
                    c["handoff"]["approved"] == true && addressed(&c["handoff"]["to"], actor);
                let mut unread_reply = false;
                if mine || same(actor, &c["creator"]) {
                    let legacy_name = display(actor);
                    if let Some(entry) = c["thread"].as_array().and_then(|t| {
                        t.iter().rev().find(|v| {
                            is_reply(v)
                                && match v.get("author_id") {
                                    Some(id) => !same(actor, id),
                                    None => v["author"] != legacy_name,
                                }
                        })
                    }) {
                        let key = c["id"].to_string();
                        unread_reply = replies.get(&key) != Some(entry);
                        if unread_reply {
                            replies.insert(key, entry.clone());
                        }
                    }
                }
                if !(incoming || handoff || unread_reply || peglane_core::in_conflict(&c, actor)) {
                    continue;
                }
            }
            if c["holder"].is_object() {
                let presence = holders
                    .get_or_insert_with(|| HolderSessions::new(&node_id, &sessions, &remote, peers))
                    .presence(&c["holder"]);
                if let Some(version) = &mut next_version {
                    version.holders.insert(presence.projection(&c["holder"]));
                }
                presence.show(&mut c["holder"]);
            }
            c["mine"] = json!(mine);
            c.as_object_mut().unwrap().remove("previous");
            cards.push(if page.is_some() { list_card(c) } else { c });
        }
        if let Some(page) = page {
            result["counts"] = page.counts;
            if page.more {
                result["next_after"] = cards.last().unwrap()["id"].clone();
            }
        }
        result["cards"] = Value::Array(cards);

        Ok((result, next_version))
    }
}

#[derive(Default)]
struct StopQueue {
    workers: usize,
    pending: VecDeque<(String, Box<dyn FnOnce() + Send>)>,
}

#[derive(Default)]
struct StopReads {
    queue: Mutex<StopQueue>,
    #[cfg(test)]
    finished: std::sync::Condvar,
}

impl StopReads {
    // Submit in session reservation order. At most two Git commands can run
    // concurrently, and only the newest queued read for each run can still apply.
    fn submit(self: &Arc<Self>, run: String, mut read: Box<dyn FnOnce() + Send>) {
        let mut queue = self.queue.lock().unwrap();
        if queue.workers == 2 {
            queue.pending.retain(|(id, _)| id != &run);
            queue.pending.push_back((run, read));
            return;
        }
        let reads = self.clone();
        let worker = thread::Builder::new().spawn(move || {
            loop {
                read();
                let mut queue = reads.queue.lock().unwrap();
                let Some((_, next)) = queue.pending.pop_front() else {
                    queue.workers -= 1;
                    #[cfg(test)]
                    reads.finished.notify_all();
                    break;
                };
                read = next;
            }
        });
        // A failed worker launch must not fail the hook.
        if worker.is_ok() {
            queue.workers += 1;
        }
    }
}

impl App {
    fn queue_stop_read(
        &self,
        actor: &Value,
        request: uuid::Uuid,
        read: impl FnOnce() -> sessions::Worktree + Send + 'static,
    ) -> Result<()> {
        let run = actor["run_id"].as_str().context("Missing run")?.to_owned();
        let actor = actor.clone();
        let shared = self.shared.clone();
        let network = self.network.clone();
        self.stop_reads.submit(
            run.clone(),
            Box::new(move || {
                // A queued request can outlive the session or its working directory.
                // Keep finish_worktree's check for changes while Git is running.
                if !shared.lock().sessions.worktree_pending(&run, request) {
                    return;
                }
                let worktree = read();
                let changed = {
                    let mut state = shared.lock();
                    let before = state.sessions.revision();
                    state.sessions.finish_worktree(&actor, request, worktree);
                    state.sessions.revision() != before
                };
                if changed {
                    network.read().unwrap().notify();
                }
            }),
        );
        Ok(())
    }

    #[cfg(test)]
    fn dispatch(&self, pid: u32, method: &str, p: Value) -> Result<Value> {
        self.dispatch_with_probes(
            pid,
            method,
            p,
            &StatusTrace::default(),
            &mut sessions::inspect_without_agent,
            sessions::Worktree::read,
        )
    }

    fn dispatch_traced(
        &self,
        pid: u32,
        method: &str,
        p: Value,
        trace: &StatusTrace,
    ) -> Result<Value> {
        self.dispatch_with_probes(
            pid,
            method,
            p,
            trace,
            &mut sessions::inspect,
            sessions::Worktree::read,
        )
    }

    fn dispatch_with_probes(
        &self,
        pid: u32,
        method: &str,
        p: Value,
        trace: &StatusTrace,
        probe: &mut sessions::ProcessProbe<'_>,
        read: impl FnOnce(&std::path::Path) -> sessions::Worktree + Send + 'static,
    ) -> Result<Value> {
        ensure!(p.is_object(), "Expected named parameters");
        trace.mark(StatusStage::CheckingCaller);
        let peer = self.ancestry.check_peer(pid, method, &p, probe);
        let gui = peer.desktop;
        trace.mark(StatusStage::CallerChecked);
        if matches!(method, "peer_list" | "forget_peer") {
            ensure!(gui || peer.cli, "Use the Peglane desktop app or CLI");
            // Serialize the registry update with network replacement. Holding
            // only a cloned Arc here could write the previous group's cache.
            let net = self.network.read().unwrap();
            if method == "forget_peer" {
                net.forget_peer(p["node_id"].as_str().context("Expected a node ID")?)?;
            }
            let peers: Vec<_> = net
                .peers()
                .into_iter()
                .filter(|peer| !peer.node_id.is_empty())
                .collect();
            return Ok(json!({"ok":true,"peers":peers,"external_input":true}));
        }
        if !gui
            && !matches!(
                method,
                "whoami"
                    | "hook"
                    | "board_list"
                    | "task_get"
                    | "task_verify"
                    | "task_coordinate"
                    | "task_claim"
                    | "task_release"
                    | "task_update"
                    | "task_handoff"
                    | "inbox"
                    | "request_create"
                    | "attachment_save"
                    | "attachment_add"
                    | "attach_git"
                    | "fetch_git"
            )
        {
            bail!("This action requires the Peglane desktop app");
        }
        match method {
            "settings" => return self.configure(&p),
            "snapshot" => return self.snapshot(method, &p, &Value::Null),
            "set_agent_folder" => return self.set_agent_folder(&p),
            "setup" | "install_skill" => {
                let only = match p.get("provider") {
                    None if method == "install_skill" => None,
                    _ => Some(Agent::from_provider(
                        p["provider"].as_str().context("Missing provider")?,
                    )?),
                };
                let folders = self.shared.lock().settings["agent_folders"].clone();
                let targets = agents::targets(only, &folders, p.get("folders"))?;
                return if method == "setup" {
                    setup::register(&targets)
                } else {
                    skill::install(&targets)
                };
            }
            "pause" => {
                let paused = p["paused"].as_bool().context("Missing paused")?;
                self.shared.lock().paused = paused;
                self.net().set_paused(paused);
                return Ok(json!({"ok":true,"paused":paused}));
            }
            "github_connect" | "github_disconnect" => {
                if method == "github_connect" {
                    self.github.connect(&p)?;
                } else {
                    self.github.disconnect()?;
                }
                self.shared
                    .lock()
                    .errors
                    .retain(|key, _| !key.contains('/'));
                return Ok(json!({"ok":true,"github":self.github.status()}));
            }
            "refresh" => {
                return self.github.with_client(|client| {
                    self.refresh_issues(
                        || client.created(),
                        |repo, numbers| client.by_number(repo, numbers),
                    )
                });
            }
            "launch" => return self.launch(&p),
            _ => {}
        }
        let mut hook_changed = false;
        let actor = {
            let hook = method == "hook";
            let ending = (!gui && hook && p["event"] == "SessionEnd")
                .then(|| self.shared.lock().sessions.end_targets(&p));
            let caller = (!gui).then(|| {
                trace.mark(StatusStage::ResolvingSession);
                peer.identify(&p, hook, probe)
            });
            trace.mark(StatusStage::WaitingForState);
            let mut s = self.shared.request_lock(method)?;
            trace.mark(StatusStage::StateLocked);
            if let Some(caller) = caller {
                let occupant = s
                    .sessions
                    .occupant(caller, &p, hook)
                    .filter(|h| h["state"] != "starting")
                    .cloned();
                let departed = if let Some(old) = occupant {
                    drop(s);
                    let exited = sessions::process_exited(&old, probe);
                    s = self.shared.request_lock(method)?;
                    exited.then_some(old)
                } else {
                    None
                };
                // A delayed end for the previous run must not resolve to the
                // resumed conversation in the same host process.
                if let Some(targets) = ending {
                    if targets != s.sessions.end_targets(&p) {
                        return Ok(json!({"ok":true}));
                    }
                    if let Some(id) = p["run_id"].as_str()
                        && s.store.run_ended(id)?
                    {
                        return Ok(json!({"ok":true}));
                    }
                }
                let settings = s.settings.clone();
                let before = s.sync_revision();
                let (mut actor, request) =
                    s.sessions
                        .resolve(caller, &settings, &p, method, departed.as_ref());
                trace.mark(StatusStage::SessionResolved);
                if let Some(reason) = actor["session_error"].as_str() {
                    bail!("{reason}");
                }
                ensure!(
                    actor["session_conflict"] != true,
                    "Session is active in another process"
                );
                if let Some(request) = request {
                    let cwd = actor["cwd"].as_str().context("Missing working directory")?;
                    if hook && p["event"] == "Stop" {
                        let cwd = PathBuf::from(cwd);
                        self.queue_stop_read(&actor, request, move || read(&cwd))?;
                    } else {
                        drop(s);
                        let worktree = read(std::path::Path::new(cwd));
                        s = self.shared.request_lock(method)?;
                        let Some(current) = s.sessions.finish_worktree(&actor, request, worktree)
                        else {
                            if method == "hook" {
                                return Ok(json!({"ok":true,"requests":[]}));
                            }
                            bail!("Session changed while reading the working directory");
                        };
                        actor = current;
                    }
                }
                trace.mark(StatusStage::ObservingRun);
                s.observe_run(&actor)?;
                // Resolving a hook can bind imported claims without changing presence.
                hook_changed = hook && before != s.sync_revision();
                trace.mark(StatusStage::RunObserved);
                // Git bundles and the same-directory check on resume use the
                // caller's directory, independently of the displayed worktree.
                if matches!(method, "task_claim" | "attach_git" | "fetch_git") {
                    actor["cwd"] = json!(p["cwd"].as_str().unwrap_or_default());
                }
                actor
            } else {
                let settings = &s.settings;
                json!({"node":settings["name"],"node_id":settings["node_id"],"provider":"human","session":"desktop","os":settings["os"]})
            }
        };
        let result = match method {
            "whoami" | "board_list" | "hook" | "inbox" => {
                self.snapshot_traced(method, &p, &actor, trace)
            }
            "task_claim" => self.claim(&p, &actor, false),
            "task_coordinate" => return self.coordinate(&p, &actor),
            "request_create" => self.create(&p, &actor, gui),
            _ => self.task(method, &p, &actor, gui),
        };
        if hook_changed
            || !matches!(
                method,
                "hook"
                    | "whoami"
                    | "board_list"
                    | "inbox"
                    | "task_get"
                    | "task_verify"
                    | "attachment_save"
            )
        {
            self.net().notify();
        }
        result
    }
}

pub fn run() -> Result<()> {
    let dir = home()?;
    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("daemon.lock"))?;
    lock.try_lock()
        .context("Peglane daemon is already running")?;
    fs::create_dir_all(dir.join("logs"))?;
    let settings = config::load(&dir)?;
    let cfg = config::network(&dir, &settings)?;
    let store = Store::open(&dir.join("state.sqlite"), &cfg.node_id)?;
    let sessions = Sessions::restore_claims(&store, &cfg.node_id)?;
    let shared = Arc::new(Shared(Mutex::new(State {
        store,
        card_version: None,
        observed: HashMap::new(),
        #[cfg(test)]
        snapshot_reads: 0,
        sessions,
        ballots: Ballots::default(),
        remote: HashMap::new(),
        announced: HashMap::new(),
        last_reply: HashMap::new(),
        settings,
        paused: false,
        errors: HashMap::new(),
    })));
    let network = Arc::new(Network::start(cfg, shared.clone())?);
    let app = Arc::new(App {
        ancestry: sessions::McpAncestry::default(),
        github: github::Account::open(&dir),
        home: dir.clone(),
        shared,
        network: Arc::new(RwLock::new(network)),
        stop_reads: Arc::default(),
        refresh_lock: Mutex::new(()),
    });
    let mut log = File::options()
        .append(true)
        .create(true)
        .open(dir.join("logs/daemon.log"))?;
    writeln!(log, "{} listening on TCP {}", now(), app.net().port())?;
    app.background();
    ipc::serve(&dir, move |pid, method, params, trace| {
        Ok(app
            .dispatch_traced(pid, method, params, trace)
            .unwrap_or_else(|e| json!({"ok":false,"result":"denied","reason":format!("{e:#}")})))
    })
}
