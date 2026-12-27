//! Replicated board. Actions are replayed in HLC order, including after a partition.
mod claims;
pub mod coordination;
mod store;
pub use claims::*;
pub use store::{Stamp, Store};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

pub fn canonical(input: &str) -> Result<String> {
    if let Some(id) = input.strip_prefix('R').filter(|s| {
        !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) {
        return Ok(format!("R{id}"));
    }
    let raw = input.strip_prefix("gh:").unwrap_or(input);
    let (repo, n) = raw
        .split_once('#')
        .context("Expected owner/repo#number or request ID")?;
    validate_repo(repo)?;
    let number = n.parse::<u64>()?;
    ensure!(number > 0, "Expected a positive issue number");
    Ok(format!("gh:{}#{number}", repo.to_ascii_lowercase()))
}

pub fn validate_repo(repo: &str) -> Result<()> {
    let (owner, name) = repo.split_once('/').context("Expected owner/repo")?;
    for part in [owner, name] {
        ensure!(
            !part.starts_with('-')
                && !matches!(part, "" | "." | "..")
                && part.len() <= 100
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "Invalid repository"
        );
    }
    Ok(())
}

/// Keep only the stable identity used by `same`, without run or machine details.
pub fn session_identity(actor: &Value) -> Value {
    json!({"node_id":actor["node_id"],"provider":actor["provider"],"session":actor["session"]})
}

pub fn same(a: &Value, b: &Value) -> bool {
    a["session"].is_string()
        && ["node_id", "provider", "session"]
            .iter()
            .all(|k| a[*k] == b[*k])
}

fn provisional_run_matches(old: &Value, actor: &Value) -> bool {
    old["session"] == old["run_id"]
        && actor["session"].as_str().is_some_and(|id| !id.is_empty())
        && actor["session"] != old["session"]
        && ["node_id", "provider", "run_id"]
            .iter()
            .all(|k| actor[*k].as_str().is_some_and(|id| !id.is_empty()) && actor[*k] == old[*k])
}

/// A provisional conflict recipient can acquire a conversation ID only in
/// the original run. Never use this match to authorize writes to the card.
pub fn can_rebind_claimant(other: &Value, actor: &Value) -> bool {
    other["stamp"].is_object() && provisional_run_matches(other, actor)
}

pub fn can_rebind_creator(card: &Value, actor: &Value) -> bool {
    card["kind"] == "request" && provisional_run_matches(&card["creator"], actor)
}

pub fn in_conflict(card: &Value, actor: &Value) -> bool {
    card["conflict"] == true
        && (same(&card["holder"], actor)
            || card["other_claimants"]
                .as_array()
                .is_some_and(|others| others.iter().any(|other| same(actor, other))))
}

pub fn addressed(to: &Value, actor: &Value) -> bool {
    ["os", "node", "provider"]
        .iter()
        .all(|key| match to[*key].as_str() {
            None | Some("" | "any") => true,
            Some(v) => actor[*key] == v || (*key == "node" && actor["node_id"] == v),
        })
}

pub fn display(holder: &Value) -> String {
    format!(
        "{} · {} · {}",
        holder["node"].as_str().unwrap_or("?"),
        holder["provider"].as_str().unwrap_or("?"),
        holder["session"]
            .as_str()
            .unwrap_or("?")
            .chars()
            .take(4)
            .collect::<String>()
    )
}

pub fn github_id(card: &Value, number: u64) -> String {
    let repo = card["pr_repo"]
        .as_str()
        .or(card["repo"].as_str())
        .unwrap_or_default();
    format!("gh:{}#{number}", repo.to_ascii_lowercase())
}

pub fn approval_hash(c: &Value) -> String {
    let mut handoff = c["handoff"].clone();
    if let Some(h) = handoff.as_object_mut() {
        h.remove("approved");
        h.remove("pending_from");
    }
    let content = json!([
        c["id"],
        c["title"],
        c["body"],
        c["to"],
        c["repo"],
        c["parent"],
        c["attachments"],
        handoff
    ]);
    blake3::hash(content.to_string().as_bytes())
        .to_hex()
        .to_string()
}

pub fn approved_for(c: &Value, actor: &Value) -> bool {
    c["approved"] == true || same(&c["creator"], actor)
}

pub fn visible(mut card: Value, actor: &Value) -> Option<Value> {
    if !approved_for(&card, actor) {
        return None;
    }
    if card["handoff"].is_object()
        && card["handoff"]["approved"] != true
        && !same(&card["holder"], actor)
    {
        discard_pending_files(&mut card);
        card["handoff"] = Value::Null;
    }
    card.as_object_mut()?.remove("previous");
    card.as_object_mut()?.remove("accepted_handoff");
    coordination::hide(&mut card);
    if let Some(others) = card
        .get_mut("other_claimants")
        .and_then(Value::as_array_mut)
    {
        for other in others {
            let fields = other.as_object_mut()?;
            fields.remove("stamp");
            fields.remove("run_id");
        }
    }
    card["external_input"] = json!(true);
    Some(card)
}

fn blank(id: &str) -> Value {
    json!({"id":id,"status":"todo","holder":null,"generation":0,"approved":true,
           "conflict":false,"to":{},"thread":[],"attachments":[]})
}

/// Files are append-only. A pending offer can add files to an already visible
/// issue. Cancelling the offer must not accidentally publish those files.
fn discard_pending_files(card: &mut Value) {
    if let Some(first) = card["handoff"]["pending_from"].as_u64()
        && let Some(files) = card["attachments"].as_array_mut()
    {
        files.truncate(first as usize);
    }
}

fn clear_claim(c: &mut Value) {
    c.as_object_mut().unwrap().remove("yielded");
    discard_pending_files(c);
    if !c["holder"].is_null() {
        c["generation"] = json!(generation(c) + 1);
    }
    for k in ["holder", "handoff", "stamp", "previous", "accepted_handoff"] {
        c[k] = Value::Null;
    }
    c["conflict"] = json!(false);
    c["other_claimants"] = json!([]);
}

fn mark_status(c: &mut Value) {
    if c["status"] == "done" {
        clear_claim(c);
    } else if c["kind"] == "issue" && c["pr"].is_number()
        || c["kind"] == "request" && c["status"] == "review"
    {
        c["status"] = json!("review");
    } else if c["holder"].is_object() {
        c["status"] = json!("doing");
    } else {
        c["status"] = json!("todo");
    }
}

pub fn generation(card: &Value) -> u64 {
    card["generation"].as_u64().unwrap_or(0)
}

fn merge_fields(card: &mut Value, fields: &Value) {
    if let Some(fields) = fields.as_object() {
        for (k, v) in fields {
            if matches!(
                k.as_str(),
                "kind"
                    | "title"
                    | "body"
                    | "repo"
                    | "number"
                    | "parent"
                    | "url"
                    | "pr"
                    | "pr_repo"
                    | "merged"
                    | "closed_at"
                    | "to"
                    | "creator"
                    | "approved"
                    | "attachments"
                    | "labels"
                    | "assignees"
                    | "status"
                    | "branch"
                    | "commit"
                    | "last_sync"
            ) {
                card[k] = v.clone();
            }
        }
    }
}

// The first acceptance consumes the offer. Only a sibling claim from the same
// approved offer can still compete after the original owner's stamp is gone.
fn competing_handoff(card: &Value, proposal: &Value) -> bool {
    let accepted = &card["accepted_handoff"];
    proposal["handoff"] == true
        && proposal["replace"] == true
        && proposal["base"] == accepted["base"]
        && proposal["owner"] == accepted["owner"]
        && proposal["approval_hash"] == accepted["approval_hash"]
        && addressed(&accepted["to"], &proposal["holder"])
}

/// Replay is pure: no local timestamps, database reads, or process state.
pub fn reduce(id: &str, previous: Option<Value>, a: &Value) -> Option<Value> {
    let op = a["op"].as_str()?;
    if previous.is_none() && !matches!(op, "create" | "github" | "claim") {
        return None;
    }
    let mut c = previous.unwrap_or_else(|| blank(id));
    // The author can learn its conversation ID independently of a peer's
    // approval or claim. Bind the original run without editing card content.
    if op == "rebind_creator" {
        if can_rebind_creator(&c, &a["creator"]) {
            c["creator"]["session"] = a["creator"]["session"].clone();
        }
        return Some(c);
    }
    // A losing claim may have bound its conversation while disconnected.
    // Retarget only its warning, without applying the losing owner's writes.
    if op == "rebind" && a["owner"] != c["stamp"] {
        if c["conflict"] == true
            && a["base"] == c["generation"]
            && let Some(others) = c.get_mut("other_claimants").and_then(Value::as_array_mut)
            && let Some(other) = others.iter_mut().find(|other| {
                other["stamp"] == a["owner"] && can_rebind_claimant(other, &a["holder"])
            })
        {
            other["session"] = a["holder"]["session"].clone();
        }
        return Some(c);
    }
    // Bind each write to the observed claim as well as its generation. Disconnected
    // machines can independently assign the same generation to different owners.
    let owner_matches =
        if op == "claim" && a["base"] != c["generation"] && c["accepted_handoff"].is_object() {
            competing_handoff(&c, a)
        } else {
            !a["owner"].is_object() || a["owner"] == c["stamp"]
        };
    if !owner_matches || (a["base"].is_number() && a["base"] != c["generation"] && op != "claim") {
        return Some(c);
    }
    let old_hash = approval_hash(&c);
    match op {
        "claim" => {
            let base = generation(&c);
            if c["status"] == "done" {
                return Some(c);
            }
            if a["base"] != base || c["holder"].is_object() && a["replace"] != true {
                if c["holder"].is_object()
                    && a["base"].as_u64().and_then(|x| x.checked_add(1)) == Some(base)
                    && !same(&c["holder"], &a["holder"])
                {
                    c["conflict"] = json!(true);
                    let new = serde_json::from_value::<Stamp>(a["stamp"].clone()).ok()?;
                    let old = serde_json::from_value::<Stamp>(c["stamp"].clone()).ok()?;
                    let losing = if new < old { &c } else { a };
                    let other = &losing["holder"];
                    let identity = json!({
                        "node_id":other["node_id"], "provider":other["provider"], "session":other["session"],
                        "run_id":other["run_id"], "stamp":losing["stamp"]
                    });
                    if !c["other_claimants"].is_array() {
                        c["other_claimants"] = json!([]);
                    }
                    c["other_claimants"].as_array_mut()?.push(identity);
                    if new < old {
                        c["holder"] = a["holder"].clone();
                        c["stamp"] = a["stamp"].clone();
                    }
                }
                return Some(c);
            }
            if c["kind"].is_null() {
                merge_fields(&mut c, &a["fields"]);
            }
            if c["approved"] != true || !claims::permits_claim(&c, a) {
                return Some(c);
            }
            // A newly opened PR may refer to an already imported issue. Keep
            // its original title, labels and destination while adding the alias.
            if c["kind"] == "issue" && a["fields"]["pr"].is_u64() {
                c["pr"] = a["fields"]["pr"].clone();
                c["pr_repo"] = a["fields"]["pr_repo"].clone();
            }
            discard_pending_files(&mut c);
            if a["holder"]["state"] == "starting" {
                c["previous"] = json!({"holder":c["holder"],"handoff":c["handoff"],"to":c["to"]});
            }
            if a["handoff"] == true {
                // Only an accepted, approved offer can publish its note. A
                // cancelled launch puts the offer back, including that note.
                if let Some(note) = c["handoff"]["note"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                {
                    let entry = json!({"op":"handoff","note":note,"author":display(&c["holder"]),"at":a["at"]});
                    if c["previous"].is_object() {
                        c["previous"]["note_index"] = json!(c["thread"].as_array()?.len());
                    }
                    c["thread"].as_array_mut()?.push(entry);
                }
                c["to"] = c["handoff"]["to"].clone();
                c["accepted_handoff"] = json!({
                    "base":base, "owner":c["stamp"], "approval_hash":c["approval_hash"], "to":c["to"]
                });
            } else {
                c.as_object_mut()?.remove("accepted_handoff");
            }
            c["holder"] = a["holder"].clone();
            c["generation"] = json!(base + 1);
            c.as_object_mut()?.remove("yielded");
            c["stamp"] = a["stamp"].clone();
            c["conflict"] = json!(false);
            c["other_claimants"] = json!([]);
            c["handoff"] = Value::Null;
        }
        "rebind" => {
            c["holder"] = a["holder"].clone();
            c["previous"] = Value::Null;
        }
        "cancel" => {
            let prev = c["previous"].take();
            clear_claim(&mut c);
            if prev.is_object() {
                if let Some(index) = prev["note_index"].as_u64() {
                    c["thread"].as_array_mut()?.remove(index as usize);
                }
                c["to"] = prev["to"].clone();
                c["holder"] = prev["holder"].clone();
                c["handoff"] = prev["handoff"].clone();
                if c["holder"].is_object() {
                    c["stamp"] = a["stamp"].clone();
                }
            }
        }
        "coordinate" => {
            if coordination::matches_claim(&c, a) {
                let entries = c
                    .as_object_mut()?
                    .entry("exchanges")
                    .or_insert_with(|| json!([]));
                entries.as_array_mut()?.push(a["exchange"].clone());
            }
            return Some(c);
        }
        "release" => {
            if a.get("yielded").is_some()
                && (!coordination::matches_claim(&c, a)
                    || c["conflict"] == true
                    || c["handoff"].is_object()
                    || a["yielded"]["claim"] != coordination::claim(&c))
            {
                return Some(c);
            }
            if a["completed"] == true {
                if !matches!(c["kind"].as_str(), Some("issue" | "pr"))
                    || c["conflict"] == true
                    || c["holder"].is_null()
                    || a["owner"] != c["stamp"]
                    || a["base"] != c["generation"]
                {
                    return Some(c);
                }
                c["status"] = json!("done");
                if c["kind"] == "issue" && a["closed_at"].is_string() {
                    c["closed_at"] = a["closed_at"].clone();
                }
            }
            clear_claim(&mut c);
            if let Some(yielded) = a.get("yielded") {
                c["yielded"] = yielded.clone();
            }
            if c["kind"] == "request" {
                c["status"] = json!("todo");
            }
        }
        "approve" => {
            if a["approval_hash"] != old_hash {
                return Some(c);
            }
            if c["handoff"].is_object() {
                c["handoff"]["approved"] = json!(true);
                c["handoff"].as_object_mut()?.remove("pending_from");
            }
            c["approved"] = json!(true);
        }
        "handoff" => {
            let staged = c["handoff"]["pending_from"].clone();
            c["handoff"] = a["handoff"].clone();
            if staged.is_number() {
                c["handoff"]["pending_from"] = staged;
                c["handoff"]["approved"] = json!(false);
            }
        }
        "attachment" => {
            let list = c["attachments"].as_array()?;
            if !list.iter().any(|v| v["hash"] == a["attachment"]["hash"]) {
                if c["handoff"].is_object() && c["handoff"]["pending_from"].is_null() {
                    c["handoff"]["pending_from"] = json!(list.len());
                }
                c["attachments"]
                    .as_array_mut()?
                    .push(a["attachment"].clone());
            }
        }
        "github" | "patch" | "create" => {
            if op == "create" && c["kind"].is_string() {
                return Some(c);
            }
            if op == "github" {
                if let Some(observed) = a.get("close_issue") {
                    // The direct lookup can complete a claimed Issue. Preserve
                    // its Created feed so the same account can reopen it later.
                    if c["kind"] != "issue"
                        || c["status"] == "done"
                        || a["fields"]["status"] != "done"
                        || a["base"] != c["generation"]
                        || a["owner"] != c["stamp"]
                        || *observed != c["updated_at"]
                    {
                        return Some(c);
                    }
                    c.as_object_mut()?.remove("created_hidden");
                } else if let Some(login) = a["created_feed"].as_str() {
                    // A late author search from another PC must never replace
                    // an independently tracked card or overwrite ongoing work.
                    if let Some(completed_at) = a.get("reopen") {
                        if c["kind"] != "issue"
                            || c["created_feed"] != login
                            || c["status"] != "done"
                            || !c["holder"].is_null()
                            || !completed_at.is_string()
                            || *completed_at != c["updated_at"]
                            || a["base"] != c["generation"]
                        {
                            return Some(c);
                        }
                    } else if a["fields"]["kind"] != "sync"
                        && c["kind"].is_string()
                        && (c["created_feed"] != login || c["status"] != "todo")
                    {
                        return Some(c);
                    }
                    c["created_feed"] = json!(login);
                    c["created_hidden"] = json!(a["hidden"] == true);
                } else if c["created_feed"].is_string() {
                    // Repository monitoring is authoritative for all its issues,
                    // even those first discovered in an account's Created list.
                    let fields = c.as_object_mut()?;
                    fields.remove("created_feed");
                    fields.remove("created_hidden");
                }
            }
            merge_fields(&mut c, &a["fields"]);
            if c["status"] != "done" {
                c.as_object_mut()?.remove("closed_at");
            }
        }
        "comment" => {}
        _ => return Some(c),
    }
    if matches!(op, "patch" | "attachment" | "github") && approval_hash(&c) != old_hash {
        if c["handoff"].is_object() {
            c["handoff"]["approved"] = json!(false);
        } else if c["kind"] == "request" {
            c["approved"] = json!(false);
        }
    }
    if let Some(note) = a["note"].as_str().filter(|n| !n.trim().is_empty()) {
        let mut entry = json!({"note":note,"at":a["at"],"author":a["author"],"op":op});
        if let Some(author) = a.get("author_id") {
            entry["author_id"] = session_identity(author);
        }
        c["thread"].as_array_mut()?.push(entry);
    }
    c["updated_at"] = a["at"].clone();
    mark_status(&mut c);
    c["approval_hash"] = json!(approval_hash(&c));
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "gh:owner/repo#12";

    fn apply(c: Value, action: Value) -> Value {
        reduce(ID, Some(c), &action).unwrap()
    }

    fn claimed_issue() -> Value {
        let issue = reduce(
            ID,
            None,
            &json!({
                "op":"github", "fields":{"kind":"issue", "repo":"owner/repo", "title":"Fix logging"}
            }),
        )
        .unwrap();
        apply(
            issue,
            json!({
                "op":"claim", "base":0, "holder":{"session":"a","node_id":"win","provider":"codex"},
                "stamp":{"millis":1,"counter":0,"node":"win"},
                "fields":{"title":"fallback title","pr":37,"pr_repo":"owner/fork"}
            }),
        )
    }

    #[test]
    fn manual_closure_only_applies_to_the_observed_issue() {
        let mut card = claimed_issue();
        card["created_feed"] = json!("me");
        card["updated_at"] = json!("2026-01-01T00:00:00Z");
        let close = json!({"op":"github","close_issue":card["updated_at"],
            "owner":card["stamp"],"base":card["generation"],
            "fields":{"status":"done","closed_at":"2026-01-02T03:04:05Z"},
            "at":"2026-01-03T00:00:00Z"});
        let done = apply(card.clone(), close.clone());
        assert_eq!(done["status"], "done");
        assert_eq!(done["created_feed"], "me");
        assert!(done["holder"].is_null());
        assert_eq!(apply(done.clone(), close.clone()), done);
        for (key, value) in [
            ("updated_at", json!("2026-01-02T00:00:00Z")),
            ("generation", json!(generation(&card) + 1)),
            ("stamp", json!({"millis":3,"counter":1,"node":"another"})),
            ("kind", json!("pr")),
        ] {
            let mut newer = card.clone();
            newer[key] = value;
            assert_eq!(apply(newer.clone(), close.clone()), newer);
        }
    }

    #[test]
    fn authored_reopen_is_bound_to_the_observed_completion() {
        let mut card = claimed_issue();
        card["created_feed"] = json!("me");
        let done = apply(
            card.clone(),
            json!({"op":"release","owner":card["stamp"],"base":card["generation"],
                "completed":true,"at":"2026-12-01T09:00:00Z"}),
        );
        let reopen = json!({"op":"github","created_feed":"me","fields":{"kind":"issue",
            "status":"todo","pr":null},"base":done["generation"],"reopen":done["updated_at"],
            "at":"2026-12-01T10:00:00Z"});
        let open = apply(done.clone(), reopen.clone());
        assert_eq!(open["status"], "todo");
        assert_eq!(apply(open.clone(), reopen.clone()), open);
        assert_eq!(apply(card.clone(), reopen.clone()), card);
        for (key, value) in [
            ("updated_at", json!("2026-12-01T11:00:00Z")),
            ("generation", json!(generation(&done) + 1)),
            ("created_feed", Value::Null),
            ("created_feed", json!("another")),
        ] {
            let mut newer = done.clone();
            newer[key] = value;
            assert_eq!(apply(newer.clone(), reopen.clone()), newer);
        }
    }

    #[test]
    fn direct_pr_claim_adds_alias_to_imported_issue() {
        let issue = claimed_issue();
        assert_eq!(issue["title"], "Fix logging");
        assert_eq!(issue["pr"], 37);
        assert_eq!(github_id(&issue, 37), "gh:owner/fork#37");
        assert_eq!(issue["status"], "review");
    }

    #[test]
    fn pending_files_never_become_visible_on_release_or_completion() {
        let issue = apply(
            claimed_issue(),
            json!({"op":"attachment","attachment":{"hash":"original"}}),
        );
        let offer =
            json!({"op":"handoff","handoff":{"note":"check","to":{"os":"macos"},"approved":false}});
        let card = apply(issue, offer.clone());
        let card = apply(
            card,
            json!({"op":"attachment","attachment":{"hash":"pending"}}),
        );
        let card = apply(card, offer);
        let receiver = json!({"session":"b","provider":"codex","node_id":"mac"});
        let original = json!([{"hash":"original"}]);
        let hidden = visible(card.clone(), &receiver).unwrap();
        assert!(hidden["handoff"].is_null());
        assert_eq!(hidden["attachments"], original);
        for action in [
            json!({"op":"release"}),
            json!({"op":"github","fields":{"status":"done"}}),
        ] {
            let cleared = apply(card.clone(), action);
            assert_eq!(cleared["attachments"], original);
            assert_eq!(cleared["approval_hash"], approval_hash(&cleared));
        }
        let hash = approval_hash(&card);
        let approved = apply(card, json!({"op":"approve","approval_hash":hash}));
        assert_eq!(approved["approval_hash"], hash);
        assert_eq!(
            visible(approved.clone(), &receiver).unwrap()["attachments"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let changed = apply(
            approved,
            json!({"op":"github","fields":{"title":"New title"}}),
        );
        assert_eq!(changed["handoff"]["approved"], false);
    }
}
