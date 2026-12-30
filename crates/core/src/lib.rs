//! Replicated board. Actions are replayed in HLC order, including after a partition.
mod claims;
pub mod coordination;
mod reducer;
mod store;
pub use claims::*;
pub use reducer::reduce;
pub use store::{BoardSnapshot, PageCandidates, Stamp, Store};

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

/// Files are append-only. A pending offer can add files to an already visible
/// issue. Cancelling the offer must not accidentally publish those files.
fn discard_pending_files(card: &mut Value) {
    if let Some(first) = card["handoff"]["pending_from"].as_u64()
        && let Some(files) = card["attachments"].as_array_mut()
    {
        files.truncate(first as usize);
    }
}

pub fn generation(card: &Value) -> u64 {
    card["generation"].as_u64().unwrap_or(0)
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
    fn rejected_actions_do_not_record_notes_or_advance_the_card() {
        let card = claimed_issue();
        for mut action in [
            json!({"op":"create","fields":{"title":"Duplicate"}}),
            json!({"op":"patch","base":0,"fields":{"title":"Stale"}}),
            json!({"op":"release","completed":true,"base":1}),
            json!({"op":"approve","approval_hash":"obsolete"}),
            json!({"op":"github","created_feed":"me","fields":{"title":"Late"}}),
            json!({"op":"unknown"}),
        ] {
            action["note"] = json!("Should not appear");
            action["at"] = json!("2026-12-01T10:00:00Z");
            assert_eq!(apply(card.clone(), action.clone()), card, "{action}");
        }
    }

    #[test]
    fn coordination_only_appends_the_exchange_for_the_current_claim() {
        let card = claimed_issue();
        let exchange = json!({
            "pr":github_id(&card, 37), "actor":coordination::party(&card["holder"])
        });
        let mut action = json!({
            "op":"coordinate","base":card["generation"],"owner":card["stamp"],
            "exchange":exchange,"note":"Private","at":"2026-12-01T10:00:00Z"
        });
        let mut expected = card.clone();
        expected["exchanges"] = json!([exchange]);
        assert_eq!(apply(card.clone(), action.clone()), expected);
        action["exchange"]["pr"] = json!("gh:owner/fork#38");
        assert_eq!(apply(card.clone(), action), card);
    }

    #[test]
    fn cancelling_a_launch_restores_the_offer_and_keeps_later_comments() {
        let offer = apply(
            claimed_issue(),
            json!({"op":"handoff","handoff":{
                "to":{"node":"mac"},"note":"Test on Mac","approved":true
            }}),
        );
        let starting = apply(
            offer.clone(),
            json!({
                "op":"claim","base":offer["generation"],"owner":offer["stamp"],
                "replace":true,"handoff":true,"approval_hash":offer["approval_hash"],
                "holder":{"node_id":"mac","session":"b","state":"starting"},
                "stamp":{"millis":2,"counter":0,"node":"mac"}
            }),
        );
        assert_eq!(starting["thread"][0]["note"], "Test on Mac");
        let commented = apply(starting, json!({"op":"comment","note":"Keep this"}));
        let cancel = json!({
            "op":"cancel","base":commented["generation"],"owner":commented["stamp"],
            "stamp":{"millis":3,"counter":0,"node":"mac"}
        });
        let restored = apply(commented, cancel.clone());
        for key in ["holder", "to", "handoff", "approval_hash"] {
            assert_eq!(restored[key], offer[key], "{key}");
        }
        assert_eq!(restored["generation"], 3);
        assert_eq!(restored["stamp"], cancel["stamp"]);
        assert_eq!(restored["thread"].as_array().unwrap().len(), 1);
        assert_eq!(restored["thread"][0]["note"], "Keep this");
        assert_eq!(apply(restored.clone(), cancel), restored);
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
