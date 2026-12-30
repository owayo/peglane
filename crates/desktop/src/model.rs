use chrono::{DateTime, Utc};
use rust_i18n::t;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub fn s<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or("")
}

pub fn list<'a>(value: &'a Value, field: &str) -> &'a [Value] {
    value[field]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

pub fn thread_count(card: &Value) -> u64 {
    card["thread_count"]
        .as_u64()
        .unwrap_or_else(|| list(card, "thread").len() as u64)
}

pub fn provider_name(provider: &str) -> &str {
    match provider {
        "claude-code" => "Claude Code",
        "codex" => "Codex",
        other => other,
    }
}

pub fn device_label(node: &Value) -> String {
    let name = s(node, "name");
    match s(node, "emoji") {
        "" => name.to_owned(),
        emoji => format!("{emoji} {name}"),
    }
}

fn device<'a>(id: &str, snapshot: &'a Value) -> Option<&'a Value> {
    if id.is_empty() || id == "any" {
        return None;
    }
    std::iter::once(&snapshot["settings"])
        .chain(list(snapshot, "peers"))
        .find(|p| s(p, "node_id") == id)
}

pub fn holder_label(holder: &Value, snapshot: &Value) -> String {
    device(s(holder, "node_id"), snapshot)
        .map_or_else(|| s(holder, "node").to_owned(), device_label)
}

pub fn person(holder: &Value, snapshot: &Value) -> String {
    [
        holder_label(holder, snapshot),
        provider_name(s(holder, "provider")).to_owned(),
        s(holder, "session").chars().take(4).collect(),
    ]
    .into_iter()
    .filter(|v| !v.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

pub fn card_destination(card: &Value) -> &Value {
    // The original destination stays on the card until the handoff is accepted.
    let handoff = &card["handoff"];
    if handoff["approved"] == true {
        &handoff["to"]
    } else {
        &card["to"]
    }
}

pub fn address(value: &Value, snapshot: &Value) -> String {
    if !value.is_object() {
        return String::new();
    }
    let id = s(value, "node");
    let node = match device(id, snapshot) {
        Some(p) => device_label(p),
        None => id.to_owned(),
    };
    let os = match s(value, "os") {
        "macos" => "macOS",
        "windows" => "Windows",
        _ => "",
    };
    [node.as_str(), os, provider_name(s(value, "provider"))]
        .into_iter()
        .filter(|x| !x.is_empty() && *x != "any")
        .collect::<Vec<_>>()
        .join(" · ")
}

pub fn age(date: &str) -> String {
    let Ok(dt) = DateTime::parse_from_rfc3339(date) else {
        return date.into();
    };
    let elapsed = Utc::now().signed_duration_since(dt);
    match elapsed.num_minutes() {
        ..=0 => t!("now").into_owned(),
        minutes @ 1..60 => t!("minutes", n = minutes).into_owned(),
        60..1440 => t!("hours", n = elapsed.num_hours()).into_owned(),
        _ => t!("days", n = elapsed.num_days()).into_owned(),
    }
}

pub fn pending(card: &Value) -> bool {
    (card["kind"] == "request" && card["approved"] == false) || card["handoff"]["approved"] == false
}

pub fn local(to: &Value, settings: &Value) -> bool {
    let node = s(to, "node");
    let os = s(to, "os");
    (node.is_empty()
        || node == "any"
        || node == s(settings, "node_id")
        || node == s(settings, "name"))
        && (os.is_empty() || os == "any" || os == s(settings, "os"))
}

pub fn event(card: &Value, settings: &Value) -> Option<&'static str> {
    if card["conflict"] == true {
        return Some("conflict");
    }
    if pending(card) {
        return Some("pending");
    }
    if card["status"] == "review"
        && card["kind"] == "request"
        && card["creator"]["node_id"] == settings["node_id"]
    {
        return Some("report");
    }
    if (card["kind"] == "request" && card["status"] == "todo"
        || card["handoff"]["approved"] == true)
        && local(card_destination(card), settings)
    {
        return Some("incoming");
    }
    None
}

pub fn inbox(card: &Value, settings: &Value) -> bool {
    inbox_action(card, settings).is_some()
}

pub fn inbox_action(card: &Value, settings: &Value) -> Option<&'static str> {
    match event(card, settings) {
        Some("pending") if card["handoff"]["approved"] == false => Some("approve_handoff"),
        Some("pending") => Some("approve_request"),
        Some("incoming") if card["handoff"]["approved"] == true => Some("accept_handoff"),
        Some(action) => Some(action),
        None if card["holder"]["state"] == "interrupted" => Some("interrupted"),
        None => None,
    }
}

pub fn waiting_elsewhere(agent: &Value, settings: &Value) -> bool {
    agent["node_id"] != settings["node_id"] && agent["state"] == "waiting"
}

pub const FILTER_FIELDS: [&str; 4] = ["repo", "pc", "provider", "destination"];

#[derive(Default)]
pub struct CardFilters {
    pub show_done: bool,
    pub values: BTreeMap<&'static str, String>,
    pub query: String,
}

pub struct CardResults<'a> {
    pub cards: Vec<&'a Value>,
    pub hidden_issues: usize,
    pub total: usize,
    pub options: BTreeMap<&'static str, BTreeMap<String, usize>>,
    pub pc_labels: BTreeMap<String, String>,
    destination_labels: BTreeMap<String, String>,
}

impl CardResults<'_> {
    pub fn label(&self, field: &str, value: &str) -> String {
        match field {
            "pc" => self.pc_labels.get(value),
            "destination" => self.destination_labels.get(value),
            _ => None,
        }
        .cloned()
        .unwrap_or_else(|| value.to_owned())
    }
}

impl CardFilters {
    pub fn active(&self) -> bool {
        !self.values.is_empty() || !self.query.trim().is_empty()
    }

    pub fn includes(&self, card: &Value) -> bool {
        self.show_done || card["status"] != "done"
    }

    #[cfg(test)]
    fn results<'a>(&self, data: &'a Value, inbox_only: bool) -> CardResults<'a> {
        let mut index = CardIndex::default();
        index.update(data);
        index.results(data, self, inbox_only)
    }
}

// Keep positions, never cloned cards or references into a previous snapshot.
#[derive(Default)]
pub struct CardIndex {
    display: Option<DisplayKey>,
    positions: HashMap<Box<str>, usize>,
    rows: Vec<CardRow>,
    inbox_counts: [usize; 2],
    scope: Option<FilterScope>,
}

#[derive(PartialEq)]
struct DisplayKey {
    version: String,
    local: [String; 5],
    peers: Vec<[String; 3]>,
}

struct CardRow {
    inbox: bool,
    text: Option<Box<str>>,
}

impl CardIndex {
    /// Called when installing a snapshot. Legacy daemons lack a version, so
    /// even equal-length arrays must be reindexed on each replacement.
    /// Returns whether the card rows and their display metadata were rebuilt.
    pub fn update(&mut self, data: &Value) -> bool {
        let cards = list(data, "cards");
        let settings = &data["settings"];
        let display = data["cards_version"].as_str().map(|version| DisplayKey {
            version: version.to_owned(),
            local: ["node_id", "name", "emoji", "os", "language"]
                .map(|k| s(settings, k).to_owned()),
            peers: list(data, "peers")
                .iter()
                .map(|peer| ["node_id", "name", "emoji"].map(|k| s(peer, k).to_owned()))
                .collect(),
        });
        if display.is_some() && display == self.display && cards.len() == self.rows.len() {
            return false;
        }
        self.display = display;
        self.scope = None;
        self.rows.clear();
        self.positions.clear();
        self.inbox_counts = [0; 2];
        self.rows.reserve(cards.len());
        self.positions.reserve(cards.len());
        for (i, card) in cards.iter().enumerate() {
            let id = s(card, "id");
            if !id.is_empty() {
                self.positions.entry(id.into()).or_insert(i);
            }
            let inbox = inbox(card, settings);
            if inbox {
                self.inbox_counts[0] += usize::from(card["status"] != "done");
                self.inbox_counts[1] += 1;
            }
            self.rows.push(CardRow { inbox, text: None });
        }
        true
    }

    pub fn get<'a>(&self, data: &'a Value, id: &str) -> Option<&'a Value> {
        if id.is_empty() {
            return None;
        }
        list(data, "cards").get(*self.positions.get(id)?)
    }

    pub fn inbox_count(&self, show_done: bool) -> usize {
        self.inbox_counts[usize::from(show_done)]
    }

    #[cfg(test)]
    pub fn results<'a>(
        &mut self,
        data: &'a Value,
        filters: &CardFilters,
        inbox_only: bool,
    ) -> CardResults<'a> {
        self.results_with_refresh(data, filters, inbox_only, None)
    }

    pub fn results_with_refresh<'a>(
        &mut self,
        data: &'a Value,
        filters: &CardFilters,
        inbox_only: bool,
        report: Option<&IssueRefresh>,
    ) -> CardResults<'a> {
        if self.scope.as_ref().is_none_or(|scope| {
            scope.show_done != filters.show_done || scope.inbox_only != inbox_only
        }) {
            self.scope = Some(FilterScope::new(data, &self.rows, filters, inbox_only));
        }
        let scope = self.scope.as_mut().unwrap();
        let cards = list(data, "cards");
        if scope.values.as_ref() != Some(&filters.values) {
            scope.values = Some(filters.values.clone());
            scope.query.clear();
            scope.candidates.clear();
            let selected = FILTER_FIELDS.map(|field| filters.values.get(field));
            for (i, destination) in &scope.entries {
                if filters.values.is_empty()
                    || filter_fields(&cards[*i], destination)
                        .into_iter()
                        .zip(selected)
                        .all(|(actual, expected)| expected.is_none_or(|v| v == actual))
                {
                    scope.candidates.push(*i);
                }
            }
        }
        let visible = if filters.query.trim().is_empty() {
            &scope.candidates
        } else {
            if scope.query != filters.query {
                scope.query.clone_from(&filters.query);
                scope.matches.clear();
                let query = filters.query.to_lowercase();
                let terms: Vec<_> = query.split_whitespace().collect();
                let mut buffer = String::new();
                for &i in &scope.candidates {
                    let text = self.rows[i]
                        .text
                        .get_or_insert_with(|| search_text(&cards[i], data, &mut buffer));
                    if terms.iter().all(|term| text.contains(term)) {
                        scope.matches.push(i);
                    }
                }
            }
            &scope.matches
        };
        let hidden_issues = report
            .filter(|_| !inbox_only && filters.active())
            .map_or(0, |report| report.hidden(cards, &self.positions, visible));
        CardResults {
            hidden_issues,
            // Filters only remove rows and preserve their original order.
            cards: if visible.len() == cards.len() {
                cards.iter().collect()
            } else {
                visible.iter().map(|&i| &cards[i]).collect()
            },
            total: scope.entries.len(),
            options: scope.options.clone(),
            pc_labels: scope.pc_labels.clone(),
            destination_labels: scope.destination_labels.clone(),
        }
    }
}

// Counts and labels depend only on the board/inbox scope and Done column.
// A new query can reuse the rows selected by the four dropdowns.
#[derive(Default)]
struct FilterScope {
    show_done: bool,
    inbox_only: bool,
    entries: Vec<(usize, String)>,
    options: BTreeMap<&'static str, BTreeMap<String, usize>>,
    pc_labels: BTreeMap<String, String>,
    destination_labels: BTreeMap<String, String>,
    values: Option<BTreeMap<&'static str, String>>,
    candidates: Vec<usize>,
    query: String,
    matches: Vec<usize>,
}

impl FilterScope {
    fn new(data: &Value, rows: &[CardRow], filters: &CardFilters, inbox_only: bool) -> Self {
        let mut scope = Self {
            show_done: filters.show_done,
            inbox_only,
            ..Self::default()
        };
        for (i, card) in list(data, "cards").iter().enumerate() {
            if !filters.includes(card) || inbox_only && !rows[i].inbox {
                continue;
            }
            let destination = scope.destination_key(card_destination(card), data);
            let values = filter_fields(card, &destination);
            let pc = values[1];
            if !pc.is_empty() && !scope.pc_labels.contains_key(pc) {
                scope
                    .pc_labels
                    .insert(pc.to_owned(), holder_label(&card["holder"], data));
            }
            for (field, value) in FILTER_FIELDS.into_iter().zip(values) {
                if !value.is_empty() {
                    let counts = scope.options.entry(field).or_default();
                    if let Some(count) = counts.get_mut(value) {
                        *count += 1;
                    } else {
                        counts.insert(value.to_owned(), 1);
                    }
                }
            }
            scope.entries.push((i, destination));
        }
        scope
    }

    fn destination_key(&mut self, to: &Value, data: &Value) -> String {
        let node = s(to, "node");
        if matches!(node, "" | "any") {
            return address(to, data);
        }
        // Keep the three fields distinct even when an ID contains punctuation.
        let parts = [node, s(to, "os"), s(to, "provider")].map(|v| if v == "any" { "" } else { v });
        let key = serde_json::to_string(&parts).unwrap();
        if !self.destination_labels.contains_key(&key) {
            self.destination_labels
                .insert(key.clone(), address(to, data));
        }
        key
    }
}

fn filter_fields<'a>(card: &'a Value, destination: &'a str) -> [&'a str; 4] {
    let holder = &card["holder"];
    let pc = holder["node_id"].as_str().unwrap_or(s(holder, "node"));
    [
        s(card, "repo"),
        pc,
        provider_name(s(holder, "provider")),
        destination,
    ]
}

fn search_text(card: &Value, data: &Value, text: &mut String) -> Box<str> {
    use std::fmt::Write;
    // Search the displayed address, never the serialized destination key.
    text.clear();
    let destination = address(card_destination(card), data);
    for value in filter_fields(card, &destination).into_iter().chain([
        s(card, "title"),
        s(card, "id"),
        holder_label(&card["holder"], data).as_str(),
        s(&card["holder"], "session"),
        s(&card["holder"], "branch"),
    ]) {
        text.push('\n');
        text.push_str(value);
    }
    if let Some(pr) = card["pr"].as_u64() {
        let repo = card["pr_repo"].as_str().unwrap_or(s(card, "repo"));
        write!(text, "\n{repo}#{pr}").unwrap();
    }
    text.to_lowercase().into_boxed_str()
}

/// The manual refresh reports matches, including cards already on the board.
/// Card state and ordering still come from the daemon's next snapshot.
pub struct IssueRefresh {
    pub login: String,
    pub ids: BTreeSet<String>,
    pub closed: u64,
    pub unchecked: u64,
}

impl IssueRefresh {
    pub fn from_reply(reply: &Value) -> Option<Self> {
        let login = reply["login"].as_str()?.trim();
        if login.is_empty() || reply["ok"] != true {
            return None;
        }
        Some(Self {
            login: login.to_owned(),
            ids: serde_json::from_value(reply["created_ids"].clone()).ok()?,
            closed: reply["closed"].as_u64().unwrap_or_default(),
            unchecked: reply["unchecked"].as_u64().unwrap_or_default(),
        })
    }

    fn hidden(
        &self,
        cards: &[Value],
        positions: &HashMap<Box<str>, usize>,
        visible: &[usize],
    ) -> usize {
        // Both dropdowns and search preserve snapshot order. Ignore missing
        // and newly claimed issues if the refresh reply arrives first.
        self.ids
            .iter()
            .filter_map(|id| positions.get(id.as_str()))
            .filter(|&&i| cards[i]["status"] == "todo" && visible.binary_search(&i).is_err())
            .count()
    }
}

pub type Notices = BTreeSet<(&'static str, String)>;

#[cfg(test)]
fn notices(snapshot: &Value) -> Notices {
    updated_notices(snapshot, None)
}

pub fn updated_notices(snapshot: &Value, previous_cards: Option<&Notices>) -> Notices {
    let settings = &snapshot["settings"];
    let mut result = Notices::new();
    if let Some(previous) = previous_cards {
        // Session notifications depend on notify_waiting even with identical cards.
        result.extend(
            previous
                .iter()
                .filter(|(kind, _)| *kind != "waiting")
                .cloned(),
        );
    } else {
        for card in list(snapshot, "cards") {
            if let Some(kind) = event(card, settings) {
                result.insert((kind, s(card, "id").to_owned()));
            }
        }
    }
    if settings["notify_waiting"] == true {
        for session in list(snapshot, "sessions") {
            if waiting_elsewhere(session, settings) {
                result.insert(("waiting", s(session, "run_id").to_owned()));
            }
        }
    }
    result
}

type Reply = (&'static str, Result<Value, String>);

fn snapshot_version(previous: Option<&str>, snapshot: &Value) -> Result<Option<String>, String> {
    let version = snapshot["cards_version"].as_str();
    // An old daemon always sends an array. An omitted array is valid only
    // when the daemon confirms the version we sent on this request.
    if !snapshot["cards"].is_array()
        && (snapshot.get("cards").is_some() || version.is_none() || previous != version)
    {
        return Err(t!("worker_error").into_owned());
    }
    Ok(version.map(str::to_owned))
}

pub fn snapshot_update(current: &mut Value, mut next: Value, reconnected: bool) -> Option<Value> {
    if next.get("cards").is_none() {
        // Compare only the metadata and move the existing array without copying it.
        let cards = current.as_object_mut()?.remove("cards")?;
        if !reconnected && *current == next {
            current["cards"] = cards;
            return None;
        }
        next["cards"] = cards;
    } else if !reconnected && !next["cards_version"].is_string() && *current == next {
        return None;
    }
    Some(next)
}

enum Pending {
    Integration(&'static str, Value),
    Other,
}

// Each worker has at most one outstanding IPC request. The UI decides
// which results are still current before issuing the next request.
struct IpcWorker {
    send: mpsc::Sender<(&'static str, Value)>,
    replies: mpsc::Receiver<Reply>,
}

impl IpcWorker {
    fn start() -> Self {
        let (send, requests) = mpsc::channel::<(&'static str, Value)>();
        let (reply, replies) = mpsc::channel();
        thread::spawn(move || {
            for (index, (method, args)) in requests.into_iter().enumerate() {
                let result = if index == 0 && method == "snapshot" {
                    peglane_cli::initial_snapshot(args)
                } else {
                    peglane_cli::desktop_call(method, args)
                }
                .map_err(|e| format!("{e:#}"))
                .and_then(|result| {
                    if result["ok"] == false {
                        let reason = s(&result, "reason");
                        Err(if reason.is_empty() {
                            s(&result, "result")
                        } else {
                            reason
                        }
                        .to_owned())
                    } else {
                        Ok(result)
                    }
                });
                if reply.send((method, result)).is_err() {
                    break;
                }
            }
        });
        Self { send, replies }
    }

    fn request(&self, method: &'static str, params: Value) -> Result<(), String> {
        self.send
            .send((method, params))
            .map_err(|_| t!("worker_error").into_owned())
    }

    fn reply(&self) -> Option<Reply> {
        match self.replies.try_recv() {
            Ok(reply) => Some(reply),
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(("worker", Err(t!("worker_error").into_owned())))
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }
}

enum SnapshotPoll {
    Due(Instant),
    Waiting,
    Stale,
}

pub struct Worker {
    actions: IpcWorker,
    pending: Option<Pending>,
    snapshots: IpcWorker,
    poll: SnapshotPoll,
    version: Option<String>,
    details: IpcWorker,
    reading: bool,
    wanted: Option<String>,
}

impl Worker {
    pub fn start() -> Self {
        Self::new(IpcWorker::start(), IpcWorker::start(), IpcWorker::start())
    }

    fn new(actions: IpcWorker, snapshots: IpcWorker, details: IpcWorker) -> Self {
        Self {
            actions,
            pending: None,
            snapshots,
            poll: SnapshotPoll::Due(Instant::now()),
            version: None,
            details,
            reading: false,
            wanted: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn integrating(&self, method: &str, params: &Value) -> bool {
        matches!(&self.pending, Some(Pending::Integration(action, args)) if *action == method && args == params)
    }

    pub fn submit(&mut self, method: &'static str, params: Value) -> Result<(), String> {
        if self.busy() {
            return Err(t!("busy_error").into_owned());
        }
        let pending = if matches!(method, "setup" | "install_skill") {
            Pending::Integration(method, params.clone())
        } else {
            Pending::Other
        };
        self.actions.request(method, params)?;
        self.pending = Some(pending);
        Ok(())
    }

    pub fn request_detail(&mut self, id: &str) {
        // Even an empty ID (close) or the same ID (new board version)
        // supersedes any reply still in flight.
        self.wanted = Some(id.to_owned());
    }

    pub fn loading_detail(&self) -> bool {
        self.reading || self.wanted.is_some()
    }

    fn detail_reply(&mut self) -> Option<Reply> {
        if self.reading {
            let (_, result) = self.details.reply()?;
            self.reading = false;
            if self.wanted.is_none() {
                return Some(("task_get", result));
            }
        }
        // Discard both errors and missing-file warnings for an old selection.
        // Collapse any intervening clicks to the most recently selected card.
        if let Some(id) = self.wanted.take().filter(|id| !id.is_empty()) {
            if let Err(error) = self.details.request("task_get", json!({"card":id})) {
                return Some(("task_get", Err(error)));
            }
            self.reading = true;
        }
        None
    }

    fn poll(&mut self, now: Instant) -> Option<Reply> {
        let next = SnapshotPoll::Due(now + Duration::from_secs(2));
        match self.poll {
            SnapshotPoll::Due(at) if now < at => return None,
            SnapshotPoll::Due(_) => {}
            SnapshotPoll::Waiting => {
                let (_, result) = self.snapshots.reply()?;
                self.poll = next;
                let previous = self.version.take();
                let result = result.and_then(|snapshot| {
                    self.version = snapshot_version(previous.as_deref(), &snapshot)?;
                    Ok(snapshot)
                });
                return Some(("snapshot", result));
            }
            SnapshotPoll::Stale => {
                // Never advertise a version the UI did not consume.
                if self.snapshots.reply()?.1.is_err() {
                    self.version = None;
                }
            }
        }
        let mut args = json!({"compact":true});
        if let Some(version) = &self.version {
            args["cards_version"] = json!(version);
        }
        if let Err(error) = self.snapshots.request("snapshot", args) {
            self.poll = next;
            self.version = None;
            return Some(("snapshot", Err(error)));
        }
        self.poll = SnapshotPoll::Waiting;
        None
    }

    pub fn next_reply(&mut self) -> Option<Reply> {
        self.next_reply_at(Instant::now())
    }

    fn next_reply_at(&mut self, now: Instant) -> Option<Reply> {
        if self.pending.is_some()
            && let Some(reply) = self.actions.reply()
        {
            self.pending = None;
            // The daemon may have read the board before this action completed.
            // Drain that response first, then fetch the post-action state.
            self.poll = match self.poll {
                SnapshotPoll::Due(_) => SnapshotPoll::Due(now),
                SnapshotPoll::Waiting | SnapshotPoll::Stale => SnapshotPoll::Stale,
            };
            return Some(reply);
        }
        self.poll(now).or_else(|| self.detail_reply())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Stub {
        requests: mpsc::Receiver<(&'static str, Value)>,
        replies: mpsc::Sender<Reply>,
    }

    impl Stub {
        fn take(&self, expected: &str) -> Value {
            let (method, args) = self.requests.try_recv().unwrap();
            assert_eq!(method, expected);
            args
        }

        fn reply(&self, method: &'static str, result: Result<Value, String>) {
            self.replies.send((method, result)).unwrap();
        }
    }

    fn stub() -> (IpcWorker, Stub) {
        let (send, requests) = mpsc::channel();
        let (reply, replies) = mpsc::channel();
        (
            IpcWorker { send, replies },
            Stub {
                requests,
                replies: reply,
            },
        )
    }

    fn test_worker() -> (Worker, Stub, Stub, Stub) {
        let (actions, action) = stub();
        let (snapshots, snapshot) = stub();
        let (details, detail) = stub();
        (
            Worker::new(actions, snapshots, details),
            action,
            snapshot,
            detail,
        )
    }

    #[test]
    fn polls_report_changes_during_refresh_and_discard_the_pre_completion_snapshot() {
        let (mut worker, action, snapshot, _detail) = test_worker();
        worker.submit("refresh", json!({})).unwrap();
        action.take("refresh");
        let mut now = Instant::now();
        let mut data = Value::Null;
        let mut alerts = Notices::new();
        let mut count = 0;
        for version in ["a", "b", "b"] {
            assert!(worker.next_reply_at(now).is_none());
            let params = snapshot.take("snapshot");
            assert_eq!(params["compact"], true);
            assert_eq!(params["cards_version"], data["cards_version"]);
            assert!(worker.next_reply_at(now).is_none());
            assert!(snapshot.requests.try_recv().is_err());
            let mut value = json!({"cards_version":version,"settings":{}});
            if params["cards_version"] != version {
                value["cards"] =
                    json!([{"id":"R1","conflict":version=="b","holder":{"node":version}}]);
            }
            snapshot.reply("snapshot", Ok(value));
            let reply = worker.next_reply_at(now).unwrap().1.unwrap();
            if let Some(updated) = snapshot_update(&mut data, reply, false) {
                let next = notices(&updated);
                count += next.difference(&alerts).count();
                alerts = next;
                data = updated;
            }
            assert!(worker.busy());
            now += Duration::from_secs(2);
        }
        assert_eq!(count, 1);
        assert_eq!(data["cards"][0]["holder"]["node"], "b");
        assert!(worker.next_reply_at(now).is_none());
        assert_eq!(snapshot.take("snapshot")["cards_version"], "b");
        now += Duration::from_secs(10);
        assert!(worker.next_reply_at(now).is_none());
        assert!(snapshot.requests.try_recv().is_err());
        action.reply("refresh", Ok(json!({"ok":true})));
        assert_eq!(worker.next_reply_at(now).unwrap().0, "refresh");
        assert!(!worker.busy());
        snapshot.reply("snapshot", Ok(json!({"cards_version":"stale","cards":[]})));
        assert!(worker.next_reply_at(now).is_none());
        assert_eq!(snapshot.take("snapshot")["cards_version"], "b");
        snapshot.reply("snapshot", Ok(json!({"cards_version":"b","settings":{}})));
        let reply = worker.next_reply_at(now).unwrap().1.unwrap();
        assert!(snapshot_update(&mut data, reply, false).is_none());
        assert_eq!(notices(&data), alerts);
    }

    #[test]
    fn reconnect_discards_the_last_version_and_accepts_a_legacy_response() {
        let (mut worker, _action, snapshot, _detail) = test_worker();
        let mut now = Instant::now();
        for (version, result) in [
            (Value::Null, Ok(json!({"cards_version":"v","cards":[]}))),
            (json!("v"), Err("offline".to_owned())),
            (Value::Null, Ok(json!({"cards":[{"id":"R1"}]}))),
            (Value::Null, Ok(json!({"cards":[]}))),
        ] {
            assert!(worker.next_reply_at(now).is_none());
            assert_eq!(snapshot.take("snapshot")["cards_version"], version);
            snapshot.reply("snapshot", result.clone());
            assert_eq!(worker.next_reply_at(now).unwrap().1, result);
            now += Duration::from_secs(2);
        }
    }

    #[test]
    fn slow_details_coalesce_selection_and_do_not_consume_action_replies() {
        let (mut worker, action, snapshot, detail) = test_worker();
        worker.request_detail("R1");
        assert!(worker.next_reply().is_none());
        assert_eq!(detail.take("task_get")["card"], "R1");
        snapshot.take("snapshot");
        worker.request_detail("R2");
        worker.request_detail("R3");
        worker.submit("comment", json!({"card":"R3"})).unwrap();
        assert!(worker.submit("comment", json!({"card":"R3"})).is_err());
        action.take("comment");
        snapshot.reply("snapshot", Ok(json!({"cards":[]})));
        assert_eq!(worker.next_reply().unwrap().0, "snapshot");
        assert!(detail.requests.try_recv().is_err());
        detail.reply("task_get", Err("stale".into()));
        assert!(worker.next_reply().is_none());
        assert_eq!(detail.take("task_get")["card"], "R3");
        detail.reply("task_get", Ok(json!({"card":{"id":"R3"}})));
        assert_eq!(worker.next_reply().unwrap().1.unwrap()["card"]["id"], "R3");
        assert!(worker.busy());
        action.reply("comment", Ok(json!({})));
        assert_eq!(worker.next_reply().unwrap().0, "comment");
        assert!(!worker.busy());
        worker.request_detail("R4");
        assert!(worker.next_reply().is_none());
        assert_eq!(detail.take("task_get")["card"], "R4");
        worker.request_detail("");
        detail.reply("task_get", Err("closed".into()));
        assert!(worker.next_reply().is_none());
        assert!(detail.requests.try_recv().is_err());
    }

    #[test]
    fn a_new_read_supersedes_a_slow_reply_even_for_the_same_card() {
        let (mut worker, _action, _snapshot, detail) = test_worker();
        let now = Instant::now();
        worker.request_detail("R1");
        assert!(worker.next_reply_at(now).is_none());
        assert_eq!(detail.take("task_get")["card"], "R1");
        worker.request_detail("R1");
        detail.reply("task_get", Ok(json!({"card":{"id":"R1","body":"old"}})));
        assert!(worker.next_reply_at(now).is_none());
        assert_eq!(detail.take("task_get")["card"], "R1");

        // Returning to R1 must not revive a read from the previous selection.
        worker.request_detail("R2");
        worker.request_detail("R1");
        detail.reply("task_get", Err("stale".into()));
        assert!(worker.next_reply_at(now).is_none());
        assert_eq!(detail.take("task_get")["card"], "R1");
        let fresh = json!({"card":{"id":"R1","body":"new","thread":[{"note":"new"}]}});
        detail.reply("task_get", Ok(fresh.clone()));
        assert_eq!(worker.next_reply_at(now).unwrap().1.unwrap(), fresh);
        assert!(worker.next_reply_at(now).is_none());
        assert!(detail.requests.try_recv().is_err());
    }

    #[test]
    fn snapshot_reuse_requires_a_matching_version_and_keeps_live_metadata() {
        let mut current = json!({"cards_version":"one","settings":{"os":"macos"},
            "cards":[{"kind":"request","id":"R1","status":"todo","to":{"os":"windows"}}]});
        let mut metadata = json!({"cards_version":"one","settings":{"os":"macos"}});
        assert_eq!(
            snapshot_version(None, &current).unwrap().as_deref(),
            Some("one")
        );
        assert!(snapshot_version(None, &metadata).is_err());
        assert!(snapshot_version(Some("other"), &metadata).is_err());
        assert!(snapshot_version(Some("one"), &metadata).is_ok());
        let cards = list(&current, "cards").as_ptr();
        assert!(snapshot_update(&mut current, metadata.clone(), false).is_none());
        assert_eq!(list(&current, "cards").as_ptr(), cards);
        assert!(notices(&current).is_empty());
        metadata["settings"]["os"] = json!("windows");
        metadata["settings"]["notify_waiting"] = json!(true);
        metadata["sessions"] = json!([{"node_id":"two","run_id":"run","state":"waiting"}]);
        let update = snapshot_update(&mut current, metadata, false).unwrap();
        assert_eq!(list(&update, "cards").as_ptr(), cards);
        assert_eq!(
            notices(&update),
            Notices::from([("incoming", "R1".into()), ("waiting", "run".into())])
        );
    }

    #[test]
    fn old_daemons_and_full_empty_boards_replace_the_previous_cards() {
        let mut current = json!({"cards_version":"one","cards":[{"id":"R1"}]});
        let empty = json!({"cards_version":"two","cards":[]});
        assert_eq!(
            snapshot_update(&mut current, empty.clone(), false),
            Some(empty)
        );
        let legacy = json!({"cards":[]});
        assert_eq!(snapshot_version(Some("one"), &legacy), Ok(None));
        current = snapshot_update(&mut current, legacy.clone(), false).unwrap();
        assert!(snapshot_update(&mut current, legacy.clone(), false).is_none());
        assert_eq!(
            snapshot_update(&mut current, legacy.clone(), true),
            Some(legacy)
        );
    }

    #[test]
    fn inbox_distinguishes_approvals_from_work_to_resume_or_review() {
        let settings = json!({"node_id":"here","os":"windows"});
        let action = |card: Value| inbox_action(&card, &settings);
        let mut request = json!({"kind":"request","status":"todo","approved":false,
            "creator":{"node_id":"here"},"to":{"node":"here"}});
        assert_eq!(action(request.clone()), Some("approve_request"));
        request["approved"] = json!(true);
        assert_eq!(action(request.clone()), Some("incoming"));
        request["status"] = json!("review");
        assert_eq!(action(request), Some("report"));
        let mut issue = json!({"kind":"issue","status":"doing","holder":{"state":"interrupted"}});
        assert_eq!(action(issue.clone()), Some("interrupted"));
        issue["handoff"] = json!({"approved":false,"to":{"node":"here"}});
        assert_eq!(action(issue.clone()), Some("approve_handoff"));
        issue["handoff"]["approved"] = json!(true);
        assert_eq!(action(issue.clone()), Some("accept_handoff"));
        issue["conflict"] = json!(true);
        assert_eq!(action(issue), Some("conflict"));
        let snapshot = json!({"settings":{"node_id":"here","notify_waiting":true},
            "cards":[{"kind":"issue","holder":{"state":"interrupted"}}],
            "sessions":[{"run_id":"a","node_id":"here","state":"waiting"},
                        {"run_id":"b","node_id":"other","state":"waiting"}]});
        assert_eq!(notices(&snapshot), Notices::from([("waiting", "b".into())]));
    }

    #[test]
    fn only_the_submitted_folder_and_action_spin_until_success_or_failure() {
        let (mut worker, action, snapshot, _detail) = test_worker();
        let Stub {
            requests,
            replies: reply,
        } = action;
        for (provider, other, result) in [
            ("claude-code", "codex", Ok(json!({"ok":true}))),
            ("codex", "claude-code", Err("setup failed".to_owned())),
        ] {
            let params = json!({"provider":provider,"folders":["one"]});
            worker.submit("setup", params.clone()).unwrap();
            assert!(worker.busy() && worker.integrating("setup", &params));
            assert!(!worker.integrating("install_skill", &params));
            assert!(!worker.integrating("setup", &json!({"provider":other,"folders":["one"]})));
            assert!(!worker.integrating("setup", &json!({"provider":provider,"folders":["two"]})));
            assert!(!worker.integrating(
                "setup",
                &json!({"provider":provider,"folders":["one","two"]})
            ));
            assert!(worker.submit("setup", params.clone()).is_err());
            assert!(worker.submit("setup", json!({"provider":other})).is_err());
            assert_eq!(requests.try_recv().unwrap(), ("setup", params.clone()));
            assert!(requests.try_recv().is_err());
            assert!(worker.next_reply().is_none());
            snapshot.take("snapshot");
            snapshot.reply("snapshot", Ok(json!({"cards":[]})));
            assert_eq!(worker.next_reply().unwrap().0, "snapshot");
            assert!(worker.integrating("setup", &params));
            reply.send(("setup", result.clone())).unwrap();
            assert_eq!(worker.next_reply(), Some(("setup", result)));
            assert!(!worker.busy() && !worker.integrating("setup", &params));
        }
        worker.submit("install_skill", json!({})).unwrap();
        assert!(worker.integrating("install_skill", &json!({})));
        assert!(!worker.integrating("setup", &json!({})));
        drop(reply);
        assert!(worker.next_reply().unwrap().1.is_err());
        assert!(!worker.busy());
        assert!(worker.next_reply().is_none());
        drop(requests);
        assert!(worker.submit("setup", json!({"provider":"codex"})).is_err());
        assert!(!worker.busy());
    }

    #[test]
    fn manual_refresh_counts_only_filtered_todo_issues_without_watched_repos() {
        let report = IssueRefresh::from_reply(&json!({
            "ok":true, "login":"user",
            "created_ids":["gh:org/a#1", "gh:org/b#2", "gh:org/c#3", "gh:org/d#4"]
        }))
        .unwrap();
        let snapshot = json!({"settings":{"repos":[]}, "cards":[
            {"id":"gh:org/a#1","repo":"org/a","status":"todo"},
            {"id":"gh:org/b#2","repo":"org/b","status":"todo"},
            {"id":"gh:org/c#3","status":"doing"},
            {"id":"gh:other/project#14","status":"todo"}
        ]});
        assert_eq!(report.login, "user");
        assert_eq!((report.closed, report.unchecked), (0, 0));
        let updated = IssueRefresh::from_reply(&json!({
            "ok":true,"login":"user","created_ids":[],"closed":2,"unchecked":1
        }))
        .unwrap();
        assert_eq!((updated.closed, updated.unchecked), (2, 1));
        let mut filters = CardFilters::default();
        let mut index = CardIndex::default();
        index.update(&snapshot);
        let mut hidden = |filters: &CardFilters, report: &IssueRefresh| {
            index
                .results_with_refresh(&snapshot, filters, false, Some(report))
                .hidden_issues
        };
        assert_eq!(hidden(&filters, &report), 0);
        filters.query = "org/a".into();
        assert_eq!(hidden(&filters, &report), 1);
        filters.query = "missing".into();
        assert_eq!(hidden(&filters, &report), 2);
        assert_eq!(hidden(&filters, &updated), 0);
        filters.query.clear();
        filters.values.insert("repo", "org/b".into());
        assert_eq!(hidden(&filters, &report), 1);
        filters.values.clear();
        assert_eq!(hidden(&filters, &report), 0);
    }

    #[test]
    fn destination_filters_track_devices_across_renames() {
        let mut data = json!({
            "settings":{"node_id":"a","name":"Desk","emoji":"🐱"},
            "peers":[{"node_id":"b","name":"Desk","emoji":"🦊"}],
            "cards":[
                {"id":"R1","to":{"node":"a"}},
                {"id":"R2","to":{"node":"b"}},
                {"id":"R3","to":{"os":"windows"}},
                {"id":"R4","to":{"provider":"codex"}},
                {"id":"R5","to":{"node":"a","os":"macos","provider":"codex"}}
            ]
        });
        let mut filters = CardFilters::default();
        let results = filters.results(&data, false);
        let options = &results.options["destination"];
        assert_eq!(options.len(), 5);
        for (index, label) in [
            "🐱 Desk",
            "🦊 Desk",
            "Windows",
            "Codex",
            "🐱 Desk · macOS · Codex",
        ]
        .into_iter()
        .enumerate()
        {
            let (key, count) = options
                .iter()
                .find(|(key, _)| results.label("destination", key) == label)
                .unwrap();
            assert_eq!(*count, 1);
            filters.values.insert("destination", key.clone());
            assert_eq!(filters.results(&data, false).cards, [&data["cards"][index]]);
        }
        data["settings"]["name"] = json!("Laptop");
        data["settings"]["emoji"] = json!("🍎");
        filters.query = "🍎 laptop".into();
        let renamed = filters.results(&data, false);
        assert_eq!(renamed.cards, [&data["cards"][4]]);
        assert_eq!(
            renamed.label("destination", &filters.values["destination"]),
            "🍎 Laptop · macOS · Codex"
        );
    }

    #[test]
    fn pc_filters_follow_ids_across_emoji_changes_and_match_visible_names() {
        let mut data = json!({
            "settings":{"node_id":"a", "name":"Desk", "emoji":"🐱"},
            "peers":[{"node_id":"b","name":"Desk","emoji":"🦊"},{"name":"Pending"}],
            "cards":[
                {"holder":{"node_id":"a","node":"Desk"}, "to":{"node":"b"}},
                {"holder":{"node_id":"b","node":"Desk"}}
            ]
        });
        let mut filters = CardFilters::default();
        filters.values.insert("pc", "a".into());
        let results = filters.results(&data, false);
        assert_eq!(results.cards, [&data["cards"][0]]);
        assert_eq!(results.label("pc", "a"), "🐱 Desk");
        assert_eq!(results.label("pc", "b"), "🦊 Desk");
        assert_eq!(address(&results.cards[0]["to"], &data), "🦊 Desk");
        assert_eq!(address(&json!({}), &data), "");
        assert!(!local(&results.cards[0]["to"], &data["settings"]));
        data["settings"]["emoji"] = json!("🍎");
        filters.query = "🍎 desk".into();
        assert_eq!(filters.results(&data, false).cards, [&data["cards"][0]]);
        data["settings"]["emoji"] = json!("");
        assert_eq!(person(&data["cards"][0]["holder"], &data), "Desk");
    }

    #[test]
    fn approved_handoffs_share_the_inbox_destination_for_search_filters_and_counts() {
        let data = json!({"settings":{"os":"macos"}, "cards":[
            {"kind":"request","status":"doing","approved":true,"to":{"os":"windows"},
                "handoff":{"approved":true,"to":{"os":"macos"}}},
            {"kind":"request","status":"doing","approved":true,"to":{"os":"macos"},
                "handoff":{"approved":true,"to":{"os":"macos"}}}
        ]});
        let mut filters = CardFilters::default();
        let results = filters.results(&data, true);
        assert_eq!((results.cards.len(), results.total), (2, 2));
        for card in &results.cards {
            assert_eq!(address(card_destination(card), &data), "macOS");
        }
        assert_eq!(
            results.options["destination"],
            BTreeMap::from([("macOS".to_owned(), 2)])
        );
        assert!(!inbox(&data["cards"][0], &json!({"os":"windows"})));
        assert_eq!(data["cards"][0]["to"]["os"], "windows");
        filters.query = "macOS".into();
        assert_eq!(filters.results(&data, true).cards, results.cards);
        filters.query = "Windows".into();
        assert!(filters.results(&data, true).cards.is_empty());
        filters.query.clear();
        filters.values.insert("destination", "macOS".into());
        assert_eq!(filters.results(&data, true).cards, results.cards);
        filters.values.insert("destination", "Windows".into());
        assert!(filters.results(&data, true).cards.is_empty());
    }

    #[test]
    fn ordinary_requests_and_unapproved_or_accepted_handoffs_use_the_card_destination() {
        let data = json!({"settings":{"os":"macos"}, "cards":[
            {"kind":"request","status":"todo","approved":true,"to":{"os":"windows"}},
            {"kind":"request","status":"doing","approved":true,"to":{"os":"windows"},
                "handoff":{"approved":false,"to":{"os":"macos"}}},
            {"kind":"request","status":"doing","approved":true,"to":{"os":"macos"},"handoff":null}
        ]});
        let cards = &data["cards"];
        let mut filters = CardFilters::default();
        assert_eq!(filters.results(&data, true).cards, [&cards[1]]);
        assert_eq!(event(&cards[1], &data["settings"]), Some("pending"));
        filters.query = "Windows".into();
        assert_eq!(filters.results(&data, false).cards, [&cards[0], &cards[1]]);
        filters.query = "macOS".into();
        assert_eq!(filters.results(&data, false).cards, [&cards[2]]);
    }

    #[test]
    fn search_combines_terms_with_filters_and_counts_only_the_current_scope() {
        let data = json!({"settings":{"os":"windows"}, "cards":[
            {"id":"gh:org/ui#23", "title":"修正 IME", "repo":"org/ui", "status":"doing",
                "pr":67, "pr_repo":"org/fork", "holder":{"node":"Desk","provider":"codex"}},
            {"id":"R100","kind":"request","title":"修正","status":"todo","to":{"os":"windows"}},
            {"id":"gh:org/old#23","status":"done","repo":"org/old","title":"修正"}
        ]});
        let mut filters = CardFilters::default();
        let board = filters.results(&data, false);
        assert_eq!((board.cards.len(), board.total), (2, 2));
        assert!(!board.options["repo"].contains_key("org/old"));
        assert_eq!(filters.results(&data, true).total, 1);
        filters.query = "  修正　ime   #23  DESK codex Fork#67 ".into();
        assert_eq!(filters.results(&data, false).cards, [&data["cards"][0]]);
        assert!(filters.results(&data, true).cards.is_empty());
        filters.values.insert("destination", "Windows".into());
        assert!(filters.results(&data, false).cards.is_empty());
        filters.query = "r100".into();
        assert_eq!(filters.results(&data, true).cards, [&data["cards"][1]]);
        filters.values.clear();
        filters.show_done = true;
        filters.query = "#23".into();
        let all = filters.results(&data, false);
        assert_eq!((all.cards.len(), all.total), (2, 3));
        assert_eq!(all.options["repo"]["org/old"], 1);
    }

    #[test]
    fn card_index_reuses_text_but_tracks_display_changes_without_a_new_version() {
        let mut data = json!({"cards_version":"one",
            "settings":{"node_id":"a","name":"Desk","emoji":"🐱","os":"macos","language":"ja"},
            "peers":[{"node_id":"b","name":"Remote","emoji":"🦊"}],
            "cards":[{"id":"R1","kind":"request","status":"todo","to":{"node":"a","os":"macos"},
                "holder":{"node_id":"b","provider":"codex"}}]});
        let mut index = CardIndex::default();
        let mut filters = CardFilters::default();
        index.update(&data);
        assert_eq!(index.inbox_count(false), 1);
        assert_eq!(index.results(&data, &filters, false).total, 1);
        assert!(index.rows[0].text.is_none());
        filters.query = "🐱 desk 🦊 remote".into();
        assert_eq!(index.results(&data, &filters, true).cards.len(), 1);
        data["peers"][0]["online"] = json!(true);
        data["sessions"] = json!([{"state":"waiting"}]);
        index.update(&data);
        assert!(index.rows[0].text.is_some());
        data["settings"]["language"] = json!("en");
        index.update(&data);
        assert!(index.rows[0].text.is_none());
        data["peers"][0]["name"] = json!("Laptop");
        data["peers"][0]["emoji"] = json!("🍎");
        index.update(&data);
        assert!(index.results(&data, &filters, false).cards.is_empty());
        filters.query = "laptop 🍎".into();
        assert_eq!(index.results(&data, &filters, false).cards.len(), 1);
        data["settings"]["name"] = json!("Office");
        data["settings"]["os"] = json!("windows");
        index.update(&data);
        assert_eq!(index.inbox_count(true), 0);
        filters.query = "Office 🍎".into();
        assert_eq!(index.results(&data, &filters, false).cards.len(), 1);
    }

    #[test]
    fn metadata_only_updates_keep_card_notices_but_refresh_waiting_sessions() {
        let mut data = json!({"cards_version":"v1","settings":{"node_id":"here","notify_waiting":false},
            "sessions":[{"node_id":"other","run_id":"chat","state":"waiting"}],
            "cards":[{"id":"R1","conflict":true}]});
        let mut index = CardIndex::default();
        assert!(index.update(&data));
        let old = updated_notices(&data, None);
        assert_eq!(old, Notices::from([("conflict", "R1".into())]));
        data["settings"]["notify_waiting"] = json!(true);
        assert!(!index.update(&data));
        let next = updated_notices(&data, Some(&old));
        assert_eq!(next, notices(&data));
        assert!(next.contains(&("waiting", "chat".into())));
        data["settings"]["notify_waiting"] = json!(false);
        assert!(!index.update(&data));
        assert_eq!(updated_notices(&data, Some(&next)), old);
        data["settings"]["language"] = json!("ja");
        assert!(index.update(&data));
        data["cards_version"] = json!("v2");
        data["cards"][0]["conflict"] = json!(false);
        assert!(index.update(&data));
        assert!(updated_notices(&data, None).is_empty());
        data["cards_version"] = Value::Null;
        assert!(index.update(&data));
        assert!(index.update(&data));
    }

    #[test]
    fn card_index_preserves_order_counts_and_selection_across_input_and_replacement() {
        let mut data = json!({"cards_version":"one","settings":{"os":"windows"},"cards":[
            {"id":"R2","repo":"org/a","title":"設定","to":{"os":"macos"}},
            {"id":"R1","repo":"org/b","title":"設定","status":"done","conflict":true},
            {"id":"R3","repo":"org/b","title":"設定","status":"doing","handoff":{"approved":true,"to":{"os":"windows"}}}
        ]});
        let mut index = CardIndex::default();
        index.update(&data);
        assert!(index.get(&data, "").is_none());
        assert_eq!(index.get(&data, "R1"), Some(&data["cards"][1]));
        assert_eq!((index.inbox_count(false), index.inbox_count(true)), (1, 2));
        let mut filters = CardFilters::default();
        for (query, count) in [("設", 2), ("設定 mac", 1), ("other", 0), ("", 2)] {
            filters.query = query.into();
            let result = index.results(&data, &filters, false);
            assert_eq!((result.cards.len(), result.total), (count, 2));
            assert_eq!(result.options["repo"]["org/b"], 1);
            if count > 0 {
                assert!(std::ptr::eq(result.cards[0], &data["cards"][0]));
            }
        }
        filters.show_done = true;
        filters.query = "windows".into();
        filters.values.insert("repo", "org/a".into());
        assert!(index.results(&data, &filters, true).cards.is_empty());
        filters.values.clear();
        let inbox = index.results(&data, &filters, true);
        assert_eq!(inbox.cards, [&data["cards"][2]]);
        assert_eq!(inbox.options["repo"]["org/b"], 2);
        data["cards_version"] = json!("two");
        data["cards"][2]["handoff"]["to"]["os"] = json!("macos");
        data["cards"][1]["id"] = json!("R4");
        index.update(&data);
        assert!(index.get(&data, "R1").is_none());
        assert_eq!(index.inbox_count(true), 1);
        assert!(index.results(&data, &filters, true).cards.is_empty());
        data["cards_version"] = Value::Null;
        index.update(&data);
        data["cards"][2]["handoff"]["to"]["os"] = json!("windows");
        index.update(&data);
        assert_eq!(index.results(&data, &filters, true).cards.len(), 1);
    }

    #[test]
    #[ignore = "ボードの絞り込みをリリースビルドで計測する"]
    fn measure_card_filters() {
        use std::{hint::black_box, time::Instant};

        fn samples(repeats: usize, mut pass: impl FnMut()) -> [f64; 7] {
            let mut run = || {
                let start = Instant::now();
                for _ in 0..repeats {
                    pass();
                }
                start.elapsed().as_secs_f64() * 1_000_000.0 / repeats as f64
            };
            run();
            std::array::from_fn(|_| run())
        }

        // Estimate retained cache storage, excluding allocator and map bookkeeping,
        // the original snapshot and temporary results returned to the renderer.
        fn retained_bytes(index: &CardIndex) -> usize {
            let display = index.display.as_ref().unwrap();
            let scope = index.scope.as_ref().unwrap();
            let labels = scope
                .pc_labels
                .iter()
                .chain(&scope.destination_labels)
                .map(|(k, v)| size_of::<(String, String)>() + k.capacity() + v.capacity())
                .sum::<usize>();
            let options = scope
                .options
                .values()
                .map(|values| {
                    size_of::<(&str, BTreeMap<String, usize>)>()
                        + values
                            .keys()
                            .map(|k| size_of::<(String, usize)>() + k.capacity())
                            .sum::<usize>()
                })
                .sum::<usize>();
            size_of::<CardIndex>()
                + display.version.capacity()
                + display.local.iter().map(String::capacity).sum::<usize>()
                + display.peers.capacity() * size_of::<[String; 3]>()
                + display
                    .peers
                    .iter()
                    .flatten()
                    .map(String::capacity)
                    .sum::<usize>()
                + index.positions.capacity() * size_of::<(Box<str>, usize)>()
                + index.positions.keys().map(|id| id.len()).sum::<usize>()
                + index.rows.capacity() * size_of::<CardRow>()
                + index
                    .rows
                    .iter()
                    .filter_map(|r| r.text.as_ref())
                    .map(|s| s.len())
                    .sum::<usize>()
                + scope.entries.capacity() * size_of::<(usize, String)>()
                + scope
                    .entries
                    .iter()
                    .map(|(_, v)| v.capacity())
                    .sum::<usize>()
                + (scope.candidates.capacity() + scope.matches.capacity()) * size_of::<usize>()
                + scope.query.capacity()
                + labels
                + options
        }

        for count in [30, 3_000] {
            let cards: Vec<_> = (0..count)
                .map(|i| {
                    let mut card = json!({
                        "id":format!("gh:org/repo{}#{i}", i % 8),
                        "repo":format!("org/repo{}", i % 8),
                        "title":format!("設定画面を改善 {i}"), "status":"doing",
                        "holder":{"node_id":"desk","provider":"codex","session":"sample"}
                    });
                    if i % 5 == 0 {
                        card["to"] = json!({"node":"laptop","os":"macos"});
                    }
                    card
                })
                .collect();
            let data = json!({"cards_version":"one","cards":cards,"settings":{"node_id":"desk","name":"Desk"},
                "peers":[{"node_id":"laptop","name":"Laptop"}]});
            let mut other = data.clone();
            other["cards_version"] = json!("two");
            other["cards"].as_array_mut().unwrap().reverse();
            let repeats = 30_000 / count;
            for query in ["", "設定 codex laptop"] {
                let mut index = CardIndex::default();
                index.update(&data);
                let filters = CardFilters {
                    query: query.into(),
                    ..Default::default()
                };
                let expected = if query.is_empty() { count } else { count / 5 };
                let redraw = samples(repeats, || {
                    let result = index.results(black_box(&data), &filters, false);
                    assert_eq!(black_box(result).cards.len(), expected);
                });
                println!("{count} cards, query={query:?}, µs/pass {redraw:?}");
                let mut swap = false;
                let replace = samples(repeats, || {
                    swap = !swap;
                    let next = black_box(if swap { &other } else { &data });
                    index.update(next);
                    let result = index.results(next, &filters, false);
                    assert_eq!(black_box(result).cards.len(), expected);
                });
                println!(
                    "{count} cards, query={query:?}, replace µs/pass {replace:?}, estimated cache {} B",
                    retained_bytes(&index)
                );
            }
            let mut index = CardIndex::default();
            let mut filters = CardFilters::default();
            index.update(&data);
            let mut inputs = ["設", "設定", "設定 co", "設定 codex", "設定 codex laptop"]
                .into_iter()
                .cycle();
            let typing = samples(repeats, || {
                let query = inputs.next().unwrap();
                query.clone_into(&mut filters.query);
                let result = index.results(black_box(&data), &filters, false);
                let expected = if query.ends_with("laptop") {
                    count / 5
                } else {
                    count
                };
                assert_eq!(black_box(result).cards.len(), expected);
            });
            println!(
                "{count} cards, typing µs/pass {typing:?}, estimated cache {} B",
                retained_bytes(&index)
            );
        }
    }

    #[test]
    fn empty_results_are_distinct_from_errors_and_old_daemons() {
        let mut result = json!({"ok":true, "login":"user", "created_ids":[]});
        assert!(IssueRefresh::from_reply(&result).unwrap().ids.is_empty());
        result["ok"] = json!(false);
        assert!(IssueRefresh::from_reply(&result).is_none());
        assert!(IssueRefresh::from_reply(&json!({"ok":true})).is_none());
    }

    #[test]
    fn inbox_matches_destination_and_shows_approvals_and_interruptions_everywhere() {
        let mac = json!({"os":"macos", "node_id":"mac-1"});
        let mut card = json!({"kind":"request","id":"R9","to":{"os":"windows"},"status":"todo","approved":false});
        assert_eq!(event(&card, &mac), Some("pending"));
        card["approved"] = json!(true);
        assert!(!inbox(&card, &mac));
        card["to"] = json!({"os":"macos","node":"mac-2"});
        assert!(!inbox(&card, &mac));
        card["to"] = json!({"node":"mac-1"});
        assert_eq!(event(&card, &mac), Some("incoming"));
        card["status"] = json!("doing");
        card["holder"] = json!({"state":"interrupted"});
        assert!(inbox(&card, &mac));
        assert_eq!(event(&card, &mac), None);
    }

    #[test]
    fn notifications_are_edges_and_contain_no_request_text() {
        let mut data = json!({"settings":{"os":"windows","node_id":"win","notify_waiting":true},
            "cards":[{"kind":"request","approved":true,"status":"review","creator":{"node_id":"win"},"title":"secret","id":"R1"}],
            "sessions":[{"state":"waiting","run_id":"r","node_id":"mac"}]});
        let baseline = notices(&data);
        assert_eq!(
            baseline,
            Notices::from([("report", "R1".into()), ("waiting", "r".into())])
        );
        data["cards"][0]["conflict"] = json!(true);
        assert_eq!(notices(&data).difference(&baseline).count(), 1);
    }
}
