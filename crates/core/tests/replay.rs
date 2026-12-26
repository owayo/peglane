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
fn losing_claim_rebind_moves_notifications_without_granting_ownership() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("board.sqlite");
    let mut win = Store::open(&path, "win")?;
    let mut mac = node("mac")?;
    let first = win.stamp();
    mac.observe(&first);
    let second = mac.stamp();
    win.append(ISSUE, claim(&first))?;
    let mut proposal = claim(&second);
    proposal["holder"]["session"] = proposal["holder"]["run_id"].clone();
    let provisional = proposal["holder"].clone();
    mac.append(ISSUE, proposal)?;
    let bound = actor("mac");
    mac.append(
        ISSUE,
        json!({"op":"rebind", "base":1, "owner":second, "holder":bound}),
    )?;
    mac.append(
        ISSUE,
        json!({"op":"patch", "base":1, "owner":second, "fields":{"pr":47}, "note":"Late"}),
    )?;
    mac.append(ISSUE, json!({"op":"release", "base":1, "owner":second}))?;
    let packet = mac.delta(&win.summary()?)?;

    // Only the losing proposal has arrived. A different run or stamp cannot
    // redirect the warning to an unrelated conversation.
    win.apply(json!([packet[0]]))?;
    let pending = win.get(ISSUE)?.unwrap();
    assert!(peglane_core::in_conflict(&pending, &provisional));
    for (key, value) in [
        ("run_id", json!("different")),
        ("node_id", json!("other")),
        ("provider", json!("codex")),
        ("session", Value::Null),
    ] {
        let mut invalid = packet[1]["action"].clone();
        invalid["holder"][key] = value;
        assert_eq!(
            peglane_core::reduce(ISSUE, Some(pending.clone()), &invalid),
            Some(pending.clone())
        );
    }
    for (key, value) in [("base", json!(0)), ("owner", json!(mac.stamp()))] {
        let mut invalid = packet[1]["action"].clone();
        invalid[key] = value;
        assert_eq!(
            peglane_core::reduce(ISSUE, Some(pending.clone()), &invalid),
            Some(pending.clone())
        );
    }

    sync(&mut win, &mut mac)?;
    let card = win.get(ISSUE)?.unwrap();
    assert!(verify(&card, &actor("win"), Some(1)));
    assert!(!verify(&card, &bound, None));
    assert!(card["pr"].is_null());
    assert_eq!(card["thread"], json!([]));
    let filtered = visible(card.clone(), &bound).unwrap();
    assert!(peglane_core::in_conflict(&filtered, &actor("win")));
    assert!(peglane_core::in_conflict(&filtered, &bound));
    assert!(!peglane_core::in_conflict(&filtered, &provisional));
    assert_eq!(
        filtered["other_claimants"],
        json!([{
            "node_id":"mac", "provider":"claude-code", "session":bound["session"]
        }])
    );
    win.apply(packet)?;
    drop(win);
    assert_eq!(Store::open(&path, "win")?.get(ISSUE)?, Some(card));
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
fn concurrent_handoff_acceptances_notify_both_recipients() -> Result<()> {
    let mut sender = node("win")?;
    let old = sender.stamp();
    sender.append(ISSUE, claim(&old))?;
    sender.append(
        ISSUE,
        json!({
            "op":"handoff", "base":1, "owner":old,
            "handoff":{"approved":false, "to":{"os":"macos"}, "note":"Test a Mac build"}
        }),
    )?;
    let hash = approval_hash(&sender.get(ISSUE)?.unwrap());
    sender.append(ISSUE, json!({"op":"approve", "approval_hash":hash}))?;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("board.sqlite");
    let mut left = Store::open(&path, "left")?;
    let mut right = node("right")?;
    sync(&mut sender, &mut left)?;
    sync(&mut sender, &mut right)?;
    let first = left.stamp();
    right.observe(&first);
    let second = right.stamp();
    let accept = |stamp: &Stamp| {
        let mut holder = actor(&stamp.node);
        holder["state"] = json!("starting");
        holder["session"] = holder["run_id"].clone();
        json!({
            "op":"claim", "stamp":stamp, "base":1, "owner":old, "holder":holder,
            "replace":true, "handoff":true, "approval_hash":hash
        })
    };
    for (store, stamp) in [(&mut left, &first), (&mut right, &second)] {
        store.append(ISSUE, accept(stamp))?;
        let holder = actor(&stamp.node);
        store.append(
            ISSUE,
            json!({"op":"rebind", "base":2, "owner":stamp, "holder":holder}),
        )?;
        let card = store.get(ISSUE)?.unwrap();
        assert!(verify(&card, &holder, Some(2)));
        assert_eq!(card["conflict"], false);
    }

    let single = left.get(ISSUE)?.unwrap();
    for (key, value) in [
        ("owner", Value::Null),
        ("owner", json!(first)),
        ("owner", json!(second)),
        ("base", json!(0)),
        ("approval_hash", json!("different")),
        ("holder", actor("win")),
        ("replace", json!(false)),
        ("handoff", json!(false)),
    ] {
        let mut invalid = accept(&second);
        invalid[key] = value;
        assert_eq!(
            peglane_core::reduce(ISSUE, Some(single.clone()), &invalid),
            Some(single.clone())
        );
    }

    let packet = right.delta(&left.summary()?)?;
    sync(&mut left, &mut right)?;
    let card = left.get(ISSUE)?.unwrap();
    assert!(verify(&card, &actor("left"), Some(2)));
    assert!(!verify(&card, &actor("right"), Some(2)));
    assert!(peglane_core::in_conflict(&card, &actor("left")));
    assert!(peglane_core::in_conflict(&card, &actor("right")));
    assert!(!peglane_core::in_conflict(&card, &actor("win")));
    assert_eq!(card["other_claimants"].as_array().unwrap().len(), 1);

    sender.observe(&second);
    sender.append(
        ISSUE,
        json!({"op":"patch", "base":1, "owner":old, "note":"Late"}),
    )?;
    sender.append(ISSUE, json!({"op":"release", "base":1, "owner":old}))?;
    sync(&mut sender, &mut left)?;
    left.apply(packet)?;
    drop(left);
    assert_eq!(Store::open(&path, "left")?.get(ISSUE)?, Some(card));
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
