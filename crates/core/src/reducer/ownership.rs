//! Claim ownership, including late proposals and provisional agent launches.
use crate::{
    Stamp, addressed, can_rebind_claimant, claims, coordination, discard_pending_files, display,
    generation, same,
};
use serde_json::{Value, json};

// Bind each write to the observed claim as well as its generation. Disconnected
// machines can independently assign the same generation to different owners.
pub(super) fn targets_current_claim(card: &Value, action: &Value) -> bool {
    let claim = action["op"] == "claim";
    let stale = action["base"] != card["generation"];
    if claim && stale && card["accepted_handoff"].is_object() {
        return competing_handoff(card, action);
    }
    (!action["owner"].is_object() || action["owner"] == card["stamp"])
        && (claim || !action["base"].is_number() || !stale)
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

pub(super) fn rebind_claimant(card: &mut Value, action: &Value) {
    if card["conflict"] == true
        && action["base"] == card["generation"]
        && let Some(others) = card
            .get_mut("other_claimants")
            .and_then(Value::as_array_mut)
        && let Some(other) = others.iter_mut().find(|other| {
            other["stamp"] == action["owner"] && can_rebind_claimant(other, &action["holder"])
        })
    {
        other["session"] = action["holder"]["session"].clone();
    }
}

// Only accepting a new claim records an update. A competing proposal can
// change the winner or add a warning without advancing the generation.
pub(super) fn try_claim(card: &mut Value, proposal: &Value) -> Option<bool> {
    if card["status"] == "done" {
        return Some(false);
    }
    if proposal["base"] != generation(card)
        || card["holder"].is_object() && proposal["replace"] != true
    {
        record_conflict(card, proposal)?;
        return Some(false);
    }
    if card["kind"].is_null() {
        super::merge_fields(card, &proposal["fields"]);
    }
    if card["approved"] != true || !claims::permits_claim(card, proposal) {
        return Some(false);
    }
    accept_claim(card, proposal)?;
    Some(true)
}

// Only proposals for the immediately preceding generation can compete.
// Keep the earliest stamp, and notify the other session without applying its edits.
fn record_conflict(card: &mut Value, proposal: &Value) -> Option<()> {
    if !card["holder"].is_object()
        || proposal["base"].as_u64().and_then(|x| x.checked_add(1)) != Some(generation(card))
        || same(&card["holder"], &proposal["holder"])
    {
        return Some(());
    }
    let new = serde_json::from_value::<Stamp>(proposal["stamp"].clone()).ok()?;
    let old = serde_json::from_value::<Stamp>(card["stamp"].clone()).ok()?;
    let losing: &Value = if new < old { card } else { proposal };
    let other = &losing["holder"];
    let identity = json!({
        "node_id":other["node_id"], "provider":other["provider"], "session":other["session"],
        "run_id":other["run_id"], "stamp":losing["stamp"]
    });
    card["conflict"] = json!(true);
    if !card["other_claimants"].is_array() {
        card["other_claimants"] = json!([]);
    }
    card["other_claimants"].as_array_mut()?.push(identity);
    if new < old {
        card["holder"] = proposal["holder"].clone();
        card["stamp"] = proposal["stamp"].clone();
    }
    Some(())
}

fn accept_claim(card: &mut Value, proposal: &Value) -> Option<()> {
    // A PR may refer to an imported issue. Keep its title, labels and destination.
    if card["kind"] == "issue" && proposal["fields"]["pr"].is_u64() {
        card["pr"] = proposal["fields"]["pr"].clone();
        card["pr_repo"] = proposal["fields"]["pr_repo"].clone();
    }
    discard_pending_files(card);
    if proposal["holder"]["state"] == "starting" {
        card["previous"] =
            json!({"holder":card["holder"],"handoff":card["handoff"],"to":card["to"]});
    }
    if proposal["handoff"] == true {
        accept_handoff(card, proposal)?;
    } else {
        card.as_object_mut()?.remove("accepted_handoff");
    }
    card["holder"] = proposal["holder"].clone();
    card["generation"] = json!(generation(card) + 1);
    card.as_object_mut()?.remove("yielded");
    card["stamp"] = proposal["stamp"].clone();
    card["conflict"] = json!(false);
    card["other_claimants"] = json!([]);
    card["handoff"] = Value::Null;
    Some(())
}

// Only an accepted, approved offer can publish its note. Save its position so
// cancelling the launch can remove it without losing later comments.
fn accept_handoff(card: &mut Value, proposal: &Value) -> Option<()> {
    if let Some(note) = card["handoff"]["note"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        let entry = json!({"op":"handoff","note":note,"author":display(&card["holder"]),"at":proposal["at"]});
        if card["previous"].is_object() {
            card["previous"]["note_index"] = json!(card["thread"].as_array()?.len());
        }
        card["thread"].as_array_mut()?.push(entry);
    }
    card["to"] = card["handoff"]["to"].clone();
    card["accepted_handoff"] = json!({
        "base":generation(card), "owner":card["stamp"], "approval_hash":card["approval_hash"], "to":card["to"]
    });
    Some(())
}

pub(super) fn cancel_launch(card: &mut Value, action: &Value) -> Option<()> {
    let previous = card["previous"].take();
    clear_claim(card);
    if previous.is_object() {
        if let Some(index) = previous["note_index"].as_u64() {
            card["thread"].as_array_mut()?.remove(index as usize);
        }
        card["to"] = previous["to"].clone();
        card["holder"] = previous["holder"].clone();
        card["handoff"] = previous["handoff"].clone();
        if card["holder"].is_object() {
            card["stamp"] = action["stamp"].clone();
        }
    }
    Some(())
}

pub(super) fn can_release(card: &Value, action: &Value) -> bool {
    if let Some(yielded) = action.get("yielded")
        && (!coordination::matches_claim(card, action)
            || card["conflict"] == true
            || card["handoff"].is_object()
            || yielded["claim"] != coordination::claim(card))
    {
        return false;
    }
    action["completed"] != true
        || (matches!(card["kind"].as_str(), Some("issue" | "pr"))
            && card["conflict"] != true
            && !card["holder"].is_null()
            && action["owner"] == card["stamp"]
            && action["base"] == card["generation"])
}

pub(super) fn release(card: &mut Value, action: &Value) {
    if action["completed"] == true {
        card["status"] = json!("done");
        if card["kind"] == "issue" && action["closed_at"].is_string() {
            card["closed_at"] = action["closed_at"].clone();
        }
    }
    clear_claim(card);
    if let Some(yielded) = action.get("yielded") {
        card["yielded"] = yielded.clone();
    }
    if card["kind"] == "request" {
        card["status"] = json!("todo");
    }
}

pub(super) fn clear_claim(card: &mut Value) {
    card.as_object_mut().unwrap().remove("yielded");
    discard_pending_files(card);
    if !card["holder"].is_null() {
        card["generation"] = json!(generation(card) + 1);
    }
    for k in ["holder", "handoff", "stamp", "previous", "accepted_handoff"] {
        card[k] = Value::Null;
    }
    card["conflict"] = json!(false);
    card["other_claimants"] = json!([]);
}
