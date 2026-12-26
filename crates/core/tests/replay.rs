//! The same events must lead to the same board regardless of which computer
//! originated, replayed or forwarded them.
use std::path::Path;

use anyhow::Result;
use peglane_core::{Stamp, Store, approval_hash, canonical, github_id, verify, visible};
use serde_json::{Value, json};

const ISSUE: &str = "gh:owner/repo#12";

fn node(id: &str) -> Result<Store> {
    Store::open(Path::new(":memory:"), id)
}

fn actor(id: &str) -> Value {
    let (provider, os) = if id == "win" {
        ("codex", "windows")
    } else {
        ("claude-code", "macos")
    };
    json!({
        "node":id, "node_id":id, "provider":provider, "os":os, "state":"active",
        "session":format!("session-{id}"), "run_id":format!("run-{id}")
    })
}

fn claim(stamp: &Stamp) -> Value {
    json!({
        "op":"claim", "holder":actor(&stamp.node), "stamp":stamp, "base":0,
        "fields":{"kind":"issue", "repo":"owner/repo", "number":12, "title":"Fix logging"}
    })
}

fn sync(a: &mut Store, b: &mut Store) -> Result<()> {
    let to_a = b.delta(&a.summary()?)?;
    let to_b = a.delta(&b.summary()?)?;
    a.apply(to_a)?;
    b.apply(to_b)?;
    assert_eq!(a.summary()?, b.summary()?);
    assert_eq!(a.cards()?, b.cards()?);
    Ok(())
}

#[test]
fn earliest_proposal_wins_even_if_the_other_claim_commits_and_releases_first() -> Result<()> {
    let mut win = node("win")?;
    let mut mac = node("mac")?;
    let first = win.stamp();
    mac.observe(&first);
    let second = mac.stamp();
    mac.append(ISSUE, claim(&second))?;
    mac.append(
        ISSUE,
        json!({
            "op":"patch", "base":1, "owner":second, "fields":{"pr":99}, "note":"Losing update"
        }),
    )?;
    mac.append(ISSUE, json!({"op":"release", "base":1, "owner":second}))?;

    // Complete Windows' vote after Mac has already released its local claim.
    win.observe(&mac.stamp());
    win.append(ISSUE, claim(&first))?;
    sync(&mut win, &mut mac)?;
    let card = mac.get(ISSUE)?.unwrap();
    assert_eq!(card["conflict"], true);
    assert!(peglane_core::in_conflict(&card, &actor("win")));
    assert!(peglane_core::in_conflict(&card, &actor("mac")));
    assert!(!peglane_core::in_conflict(&card, &actor("other")));
    assert_eq!(card["status"], "doing");
    assert!(verify(&card, &actor("win"), Some(1)));
    assert!(!verify(&card, &actor("mac"), Some(1)));
    assert!(card["pr"].is_null());
    assert_eq!(card["thread"], json!([]));
    Ok(())
}

#[test]
fn reconnect_after_publish_keeps_one_card_linked_to_the_pull_request() -> Result<()> {
    let mut win = node("win")?;
    let mut mac = node("mac")?;
    let stamp = win.stamp();
    win.append(&canonical("Owner/Repo#12")?, claim(&stamp))?;
    sync(&mut win, &mut mac)?;
    win.append(
        ISSUE,
        json!({
            "op":"patch", "owner":stamp, "base":1, "fields":{"pr":37}, "note":"Opened PR"
        }),
    )?;
    assert_eq!(mac.get(ISSUE)?.unwrap()["status"], "doing");
    let packet = win.delta(&mac.summary()?)?;
    sync(&mut win, &mut mac)?;
    mac.apply(packet)?;
    let board = mac.cards()?;
    assert_eq!(board.len(), 1);
    let card = &board[0];
    assert_eq!(card["id"], ISSUE);
    assert_eq!(card["status"], "review");
    assert_eq!(card["pr"], 37);
    assert_eq!(github_id(card, 37), "gh:owner/repo#37");
    assert!(verify(card, &actor("win"), Some(1)));
    assert_eq!(card["thread"].as_array().unwrap().len(), 1);
    Ok(())
}

#[test]
fn old_owner_cannot_change_or_release_a_transferred_card() -> Result<()> {
    let mut win = node("win")?;
    let mut mac = node("mac")?;
    let old = win.stamp();
    win.append(ISSUE, claim(&old))?;
    win.append(
        ISSUE,
        json!({
            "op":"handoff", "base":1, "owner":old,
            "handoff":{"approved":false, "to":{"os":"macos"}, "note":"Test a Mac build"}
        }),
    )?;
    sync(&mut win, &mut mac)?;
    let pending = mac.get(ISSUE)?.unwrap();
    assert!(visible(pending.clone(), &actor("mac")).unwrap()["handoff"].is_null());
    assert!(verify(&pending, &actor("win"), Some(1)));
    let hash = approval_hash(&pending);
    mac.append(ISSUE, json!({"op":"approve", "approval_hash":hash}))?;
    let new = mac.stamp();
    mac.append(
        ISSUE,
        json!({
            "op":"claim", "stamp":new, "base":1, "owner":old, "holder":actor("mac"),
            "replace":true, "handoff":true, "approval_hash":hash
        }),
    )?;
    let after = mac.get(ISSUE)?.unwrap();
    assert!(verify(&after, &actor("mac"), Some(2)));
    assert!(!verify(&after, &actor("win"), Some(1)));
    assert_eq!(after["to"]["os"], "macos");
    // The sender is offline and generates events based on its old view.
    win.observe(&new);
    win.append(
        ISSUE,
        json!({
            "op":"patch", "base":1, "owner":old, "fields":{"pr":42}, "note":"Stale"
        }),
    )?;
    win.append(ISSUE, json!({"op":"release", "base":1, "owner":old}))?;
    sync(&mut win, &mut mac)?;
    assert_eq!(win.get(ISSUE)?.unwrap(), after);
    Ok(())
}

#[test]
fn approval_cannot_be_replayed_after_editing_body_destination_or_attachment() -> Result<()> {
    let mut win = node("win")?;
    let mut mac = node("mac")?;
    win.append(
        "R1",
        json!({
            "op":"create", "fields":{
                "kind":"request", "title":"Please check", "body":"Original", "creator":actor("win"),
                "approved":false, "to":{"os":"macos"}
            }
        }),
    )?;
    for edit in [
        json!({"op":"patch","fields":{"body":"Updated"}}),
        json!({"op":"patch","fields":{"to":{"node":"mac"}}}),
        json!({"op":"attachment","attachment":{"name":"build.log","hash":"abc","size":10}}),
    ] {
        sync(&mut win, &mut mac)?;
        let pending = mac.get("R1")?.unwrap();
        assert!(visible(pending.clone(), &actor("mac")).is_none());
        assert!(visible(pending.clone(), &actor("win")).is_some());
        let approve = json!({"op":"approve","approval_hash":approval_hash(&pending)});
        mac.append("R1", approve.clone())?;
        sync(&mut win, &mut mac)?;
        assert!(visible(mac.get("R1")?.unwrap(), &actor("mac")).is_some());
        win.append("R1", edit)?;
        win.append("R1", approve)?;
        sync(&mut win, &mut mac)?;
        assert!(visible(mac.get("R1")?.unwrap(), &actor("mac")).is_none());
    }
    Ok(())
}
