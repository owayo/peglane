//! Pure card transitions. Replay uses only the event and the previous card.
mod ownership;

use crate::{approval_hash, can_rebind_creator, coordination, session_identity};
use serde_json::{Value, json};

/// Apply one event in replay order. Only ordinary card updates record a note
/// and advance the timestamp. Identity and coordination changes return early.
pub fn reduce(id: &str, previous: Option<Value>, action: &Value) -> Option<Value> {
    let op = action["op"].as_str()?;
    let mut card = match previous {
        Some(card) => card,
        None if matches!(op, "create" | "github" | "claim") => blank(id),
        None => return None,
    };

    // A conversation ID may become known after a peer approves or claims the
    // card. Binding a creator or losing claimant never authorizes other edits.
    match op {
        "rebind_creator" => {
            if can_rebind_creator(&card, &action["creator"]) {
                card["creator"]["session"] = action["creator"]["session"].clone();
            }
            return Some(card);
        }
        "rebind" if action["owner"] != card["stamp"] => {
            ownership::rebind_claimant(&mut card, action);
            return Some(card);
        }
        _ if !ownership::targets_current_claim(&card, action) => return Some(card),
        // A late GitHub timestamp belongs to one observed completion. Preserve
        // updated_at: it also guards reopens and controls board retention.
        "patch" if action["fill_closed_at"] == true => {
            if card["kind"] == "issue"
                && card["status"] == "done"
                && card["closed_at"].is_null()
                && action["base"] == card["generation"]
                && action["at"].is_string()
                && action["at"] == card["updated_at"]
                && action["fields"]["closed_at"].is_string()
            {
                card["closed_at"] = action["fields"]["closed_at"].clone();
            }
            return Some(card);
        }
        "coordinate" => {
            if coordination::matches_claim(&card, action) {
                let entries = card
                    .as_object_mut()?
                    .entry("exchanges")
                    .or_insert_with(|| json!([]));
                entries.as_array_mut()?.push(action["exchange"].clone());
            }
            return Some(card);
        }
        "claim" => {
            if !ownership::try_claim(&mut card, action)? {
                return Some(card);
            }
        }
        "rebind" => {
            card["holder"] = action["holder"].clone();
            card["previous"] = Value::Null;
        }
        "cancel" => ownership::cancel_launch(&mut card, action)?,
        "release" if ownership::can_release(&card, action) => ownership::release(&mut card, action),
        "approve" if action["approval_hash"] == approval_hash(&card) => approve(&mut card),
        "handoff" => offer_handoff(&mut card, action),
        "create" if !card["kind"].is_string() => update_fields(&mut card, &action["fields"])?,
        "patch" | "github" | "attachment" => {
            if op == "github" && !apply_github_source(&mut card, action) {
                return Some(card);
            }
            edit_content(&mut card, action)?;
        }
        "comment" => {}
        _ => return Some(card),
    }
    record_update(&mut card, action, op)?;
    Some(card)
}

fn blank(id: &str) -> Value {
    json!({"id":id,"status":"todo","holder":null,"generation":0,"approved":true,
           "conflict":false,"to":{},"thread":[],"attachments":[]})
}

fn record_update(card: &mut Value, action: &Value, op: &str) -> Option<()> {
    if let Some(note) = action["note"].as_str().filter(|n| !n.trim().is_empty()) {
        let mut entry = json!({"note":note,"at":action["at"],"author":action["author"],"op":op});
        if let Some(author) = action.get("author_id") {
            entry["author_id"] = session_identity(author);
        }
        card["thread"].as_array_mut()?.push(entry);
    }
    card["updated_at"] = action["at"].clone();
    mark_status(card);
    card["approval_hash"] = json!(approval_hash(card));
    Some(())
}

fn mark_status(card: &mut Value) {
    if card["status"] == "done" {
        ownership::clear_claim(card);
    } else if card["kind"] == "issue" && card["pr"].is_number()
        || card["kind"] == "request" && card["status"] == "review"
    {
        card["status"] = json!("review");
    } else if card["holder"].is_object() {
        card["status"] = json!("doing");
    } else {
        card["status"] = json!("todo");
    }
}

fn approve(card: &mut Value) {
    if let Some(handoff) = card.get_mut("handoff").and_then(Value::as_object_mut) {
        handoff.insert("approved".into(), json!(true));
        handoff.remove("pending_from");
    }
    card["approved"] = json!(true);
}

fn edit_content(card: &mut Value, action: &Value) -> Option<()> {
    let old_hash = approval_hash(card);
    if action["op"] == "attachment" {
        attach(card, &action["attachment"])?;
    } else {
        update_fields(card, &action["fields"])?;
    }
    if approval_hash(card) != old_hash {
        if card["handoff"].is_object() {
            card["handoff"]["approved"] = json!(false);
        } else if card["kind"] == "request" {
            card["approved"] = json!(false);
        }
    }
    Some(())
}

fn offer_handoff(card: &mut Value, action: &Value) {
    let staged = card["handoff"]["pending_from"].clone();
    card["handoff"] = action["handoff"].clone();
    if staged.is_number() {
        card["handoff"]["pending_from"] = staged;
        card["handoff"]["approved"] = json!(false);
    }
}

fn attach(card: &mut Value, attachment: &Value) -> Option<()> {
    let files = card["attachments"].as_array()?;
    if files.iter().any(|file| file["hash"] == attachment["hash"]) {
        return Some(());
    }
    if card["handoff"].is_object() && card["handoff"]["pending_from"].is_null() {
        card["handoff"]["pending_from"] = json!(files.len());
    }
    card["attachments"].as_array_mut()?.push(attachment.clone());
    Some(())
}

// A direct lookup, a Created feed and a watched repository have different
// authority over an issue. Reject stale observations before merging any fields.
fn apply_github_source(card: &mut Value, action: &Value) -> bool {
    if let Some(observed) = action.get("close_issue") {
        // Keep the Created feed so the same account can reopen this issue.
        if card["kind"] != "issue"
            || card["status"] == "done"
            || action["fields"]["status"] != "done"
            || action["base"] != card["generation"]
            || action["owner"] != card["stamp"]
            || *observed != card["updated_at"]
        {
            return false;
        }
        if let Some(fields) = card.as_object_mut() {
            fields.remove("created_hidden");
        }
    } else if let Some(login) = action["created_feed"].as_str() {
        if let Some(completed_at) = action.get("reopen") {
            if card["kind"] != "issue"
                || card["created_feed"] != login
                || card["status"] != "done"
                || !card["holder"].is_null()
                || !completed_at.is_string()
                || *completed_at != card["updated_at"]
                || action["base"] != card["generation"]
            {
                return false;
            }
        } else if action["fields"]["kind"] != "sync"
            && card["kind"].is_string()
            && (card["created_feed"] != login || card["status"] != "todo")
        {
            return false;
        }
        card["created_feed"] = json!(login);
        card["created_hidden"] = json!(action["hidden"] == true);
    } else if card["created_feed"].is_string()
        && let Some(fields) = card.as_object_mut()
    {
        // Repository monitoring takes over issues discovered in a Created feed.
        fields.remove("created_feed");
        fields.remove("created_hidden");
    }
    true
}

fn update_fields(card: &mut Value, fields: &Value) -> Option<()> {
    merge_fields(card, fields);
    if card["status"] != "done" {
        card.as_object_mut()?.remove("closed_at");
    }
    Some(())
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
