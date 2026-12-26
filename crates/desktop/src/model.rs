use chrono::{DateTime, Utc};
use rust_i18n::t;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::mpsc,
    thread,
    time::Duration,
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
    pub total: usize,
    pub options: BTreeMap<&'static str, BTreeMap<String, usize>>,
    pub pc_labels: BTreeMap<String, String>,
    destination_labels: BTreeMap<String, String>,
}

impl CardResults<'_> {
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

    pub fn results<'a>(&self, data: &'a Value, inbox_only: bool) -> CardResults<'a> {
        let query = self.query.to_lowercase();
        let terms: Vec<_> = query.split_whitespace().collect();
        let mut text = String::new();
        let mut results = CardResults {
            cards: Vec::new(),
            total: 0,
            options: BTreeMap::new(),
            pc_labels: BTreeMap::new(),
            destination_labels: BTreeMap::new(),
        };
        for card in list(data, "cards") {
            if !self.includes(card) || (inbox_only && !inbox(card, &data["settings"])) {
                continue;
            }
            results.total += 1;
            let holder = &card["holder"];
            let to = card_destination(card);
            let destination = results.destination_key(to, data);
            let pc = holder["node_id"].as_str().unwrap_or(s(holder, "node"));
            if !pc.is_empty() && !results.pc_labels.contains_key(pc) {
                results
                    .pc_labels
                    .insert(pc.to_owned(), holder_label(holder, data));
            }
            // Search the displayed address in matches_query, never the serialized key.
            let fields = [s(card, "repo"), pc, provider_name(s(holder, "provider"))];
            let values = fields.into_iter().chain([destination.as_str()]);
            let mut matches = true;
            for (field, value) in FILTER_FIELDS.into_iter().zip(values) {
                if !value.is_empty() {
                    let values = results.options.entry(field).or_default();
                    if let Some(count) = values.get_mut(value) {
                        *count += 1;
                    } else {
                        values.insert(value.to_owned(), 1);
                    }
                }
                if self
                    .values
                    .get(field)
                    .is_some_and(|selected| selected != value)
                {
                    matches = false;
                }
            }
            if matches
                && (terms.is_empty() || matches_query(card, to, &fields, &terms, data, &mut text))
            {
                results.cards.push(card);
            }
        }
        results
    }
}

fn matches_query(
    card: &Value,
    to: &Value,
    fields: &[&str],
    terms: &[&str],
    data: &Value,
    text: &mut String,
) -> bool {
    use std::fmt::Write;
    // カードごとの検索対象だけを入れ替え、バッファと検索語は一覧全体で再利用する。
    text.clear();
    for value in fields.iter().copied().chain([
        s(card, "title"),
        s(card, "id"),
        holder_label(&card["holder"], data).as_str(),
        address(to, data).as_str(),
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
    let text = text.to_lowercase();
    terms.iter().all(|term| text.contains(term))
}

/// The manual refresh reports matches, including cards already on the board.
/// Card state and ordering still come from the daemon's next snapshot.
pub struct IssueRefresh {
    pub login: String,
    pub ids: BTreeSet<String>,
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
        })
    }

    pub fn hidden(&self, snapshot: &Value, visible: &[&Value]) -> usize {
        // The refresh response can arrive one tick before the updated snapshot.
        // Missing or newly claimed issues are not hidden by filters.
        let shown: BTreeSet<_> = visible.iter().map(|c| s(c, "id")).collect();
        list(snapshot, "cards")
            .iter()
            .filter(|c| {
                c["status"] == "todo"
                    && self.ids.contains(s(c, "id"))
                    && !shown.contains(s(c, "id"))
            })
            .count()
    }
}

pub type Notices = BTreeSet<(&'static str, String)>;

pub fn notices(snapshot: &Value) -> Notices {
    let settings = &snapshot["settings"];
    let mut result = Notices::new();
    for card in list(snapshot, "cards") {
        if let Some(kind) = event(card, settings) {
            result.insert((kind, s(card, "id").to_owned()));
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

// デーモンの起動や他の PC からの応答を待つため、通信を専用スレッドにまとめる。
pub struct Worker {
    send: mpsc::Sender<(&'static str, Value)>,
    replies: mpsc::Receiver<Reply>,
    pending: Option<Pending>,
}

impl Worker {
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
        self.send
            .send((method, params))
            .map_err(|_| t!("worker_error").into_owned())?;
        self.pending = Some(pending);
        Ok(())
    }

    pub fn next_reply(&mut self) -> Option<Reply> {
        match self.replies.try_recv() {
            // 操作への応答より先に定期取得の結果が届くことがある。
            Ok(reply @ ("snapshot", _)) => Some(reply),
            Ok(reply) => {
                self.pending = None;
                Some(reply)
            }
            Err(mpsc::TryRecvError::Disconnected) if self.pending.take().is_some() => {
                Some(("worker", Err(t!("worker_error").into_owned())))
            }
            Err(_) => None,
        }
    }

    pub fn start() -> Self {
        let (send, requests) = mpsc::channel::<(&'static str, Value)>();
        let (reply, replies) = mpsc::channel();
        thread::spawn(move || {
            let mut next = Some(("snapshot", json!({})));
            let mut version: Option<String> = None;
            loop {
                let (method, mut args) = match next
                    .take()
                    .map(Ok)
                    .unwrap_or_else(|| requests.recv_timeout(Duration::from_secs(2)))
                {
                    Ok(msg) => msg,
                    Err(mpsc::RecvTimeoutError::Timeout) => ("snapshot", json!({})),
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                if method == "snapshot"
                    && let Some(id) = &version
                {
                    args["cards_version"] = json!(id);
                }
                let result = peglane_cli::desktop_call(method, args)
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
                let result = if method == "snapshot" {
                    let previous = version.take();
                    result.and_then(|snapshot| {
                        version = snapshot_version(previous.as_deref(), &snapshot)?;
                        Ok(snapshot)
                    })
                } else {
                    result
                };
                if reply.send((method, result)).is_err() {
                    break;
                }
                if method != "snapshot" {
                    next = Some(("snapshot", json!({})));
                }
            }
        });
        Self {
            send,
            replies,
            pending: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let (send, requests) = mpsc::channel();
        let (reply, replies) = mpsc::channel();
        let mut worker = Worker {
            send,
            replies,
            pending: None,
        };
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
            reply.send(("snapshot", Ok(json!({})))).unwrap();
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
        let mut filters = CardFilters::default();
        assert_eq!(
            report.hidden(&snapshot, &filters.results(&snapshot, false).cards),
            0
        );
        filters.query = "org/a".into();
        assert_eq!(
            report.hidden(&snapshot, &filters.results(&snapshot, false).cards),
            1
        );
        assert_eq!(report.hidden(&snapshot, &[]), 2);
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
    #[ignore = "ボードの絞り込みをリリースビルドで計測する"]
    fn measure_card_filters() {
        use std::{hint::black_box, time::Instant};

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
            let data = json!({"cards":cards,"settings":{"node_id":"desk","name":"Desk"},
                "peers":[{"node_id":"laptop","name":"Laptop"}]});
            let repeats = 30_000 / count;
            for query in ["", "設定 codex laptop"] {
                let filters = CardFilters {
                    query: query.into(),
                    ..Default::default()
                };
                let expected = if query.is_empty() { count } else { count / 5 };
                let run = || {
                    let start = Instant::now();
                    for _ in 0..repeats {
                        let result = filters.results(black_box(&data), false);
                        assert_eq!(black_box(result).cards.len(), expected);
                    }
                    start.elapsed().as_micros() as f64 / repeats as f64
                };
                run();
                let samples = std::array::from_fn::<_, 7, _>(|_| run());
                println!("{count} cards, query={query:?}, µs/pass {samples:?}");
            }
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
