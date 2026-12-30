//! Rebuild stored cards from the contiguous event history visible at each node.
use std::collections::BTreeMap;

use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;

use super::{Revisions, cursor};

#[cfg(test)]
thread_local! {
    pub(super) static REPLAYED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn materialize<'a>(
    tx: Transaction<'_>,
    nodes: impl IntoIterator<Item = &'a str>,
    revisions: &mut Revisions,
) -> Result<()> {
    let dirty = advance_cursors(&tx, nodes)?;
    let mut cards_changed = false;
    let mut attachments_changed = false;
    for (card, added) in dirty {
        let repository_sync = card
            .strip_prefix("sync:")
            .is_some_and(|repo| crate::validate_repo(repo).is_ok());
        // Each base row depends only on that card's history, even in a batch.
        let current = if let Some(tail) = added
            && (tail.first == tail.last || repository_sync)
            && let Some(updated) = replay_tail(&tx, &card, tail)?
        {
            Some(updated)
        } else {
            replay_history(&tx, &card)?
        };
        // Check the old row before replacing it. Each revision advances at most once.
        cards_changed =
            cards_changed || !repository_sync || !plain_sync_update(&tx, &card, current.as_ref())?;
        attachments_changed =
            attachments_changed || touches_attachments(&tx, &card, current.as_ref())?;
        write_card(&tx, &card, current.as_ref())?;
    }
    tx.commit()?;
    if cards_changed {
        revisions.cards = revisions.cards.wrapping_add(1);
    }
    if attachments_changed {
        revisions.attachments = revisions.attachments.wrapping_add(1);
    }
    Ok(())
}

struct Tail<'a> {
    node: &'a str,
    first: i64,
    last: i64,
}

/// Only expose a contiguous prefix. Filling a gap can make events for several
/// cards visible, including cards absent from the current packet.
fn advance_cursors<'a>(
    tx: &Transaction<'_>,
    nodes: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeMap<String, Option<Tail<'a>>>> {
    let mut dirty = BTreeMap::new();
    for node in nodes {
        let old = cursor(tx, node)?;
        let mut seq = old;
        let mut stmt = tx.prepare_cached(
            "SELECT seq, card FROM events WHERE node = ?1 AND seq > ?2 ORDER BY seq",
        )?;
        let mut rows = stmt.query(params![node, old])?;
        while let Some(row) = rows.next()? {
            if row.get::<_, i64>(0)? != seq + 1 {
                break;
            }
            seq += 1;
            // Keep only consecutive additions from a single node. A suffix
            // spanning multiple nodes or interleaved sequences needs full replay.
            let card = row.get::<_, String>(1)?;
            dirty
                .entry(card)
                .and_modify(|tail: &mut Option<Tail<'a>>| {
                    if let Some(range) = tail
                        && range.node == node
                        && range.last + 1 == seq
                        && seq - range.first < super::MAX_EVENTS as i64
                    {
                        range.last = seq;
                    } else {
                        *tail = None;
                    }
                })
                .or_insert(Some(Tail {
                    node,
                    first: seq,
                    last: seq,
                }));
        }
        if seq > old {
            tx.prepare_cached(
                "INSERT INTO received (node, seq) VALUES (?1, ?2)
                 ON CONFLICT(node) DO UPDATE SET seq = excluded.seq",
            )?
            .execute(params![node, seq])?;
        }
    }
    Ok(dirty)
}

fn replay_action(card: &str, current: Option<Value>, action: &Value) -> Option<Value> {
    #[cfg(test)]
    REPLAYED.set(REPLAYED.get() + 1);
    crate::reduce(card, current, action)
}

pub(super) fn replay_history(db: &Connection, card: &str) -> Result<Option<Value>> {
    let mut stmt = db.prepare_cached(
        "SELECT e.action FROM events e JOIN received r ON e.node = r.node
         WHERE e.card = ?1 AND e.seq <= r.seq ORDER BY e.millis, e.counter, e.node, e.seq",
    )?;
    let mut current = None;
    for action in stmt.query_map([card], |row| row.get::<_, String>(0))? {
        current = replay_action(card, current, &serde_json::from_str(&action?)?);
    }
    Ok(current)
}

// The card_history index gives us the last event in replay order. Checking
// all events is conservative: a later event behind a gap forces full replay.
fn replay_tail(db: &Connection, card: &str, tail: Tail<'_>) -> Result<Option<Value>> {
    // Read the base row, never current_cards: a derived PR conflict would
    // otherwise survive a later unlink and could change release decisions.
    let cached: Option<String> = db
        .prepare_cached("SELECT value FROM cards WHERE id = ?1")?
        .query_row([card], |row| row.get(0))
        .optional()?;
    let Some(mut current) = cached.and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return Ok(None);
    };
    if current["id"] != card {
        return Ok(None);
    }
    // Check the exact suffix in reverse HLC order. Only small, plain sync
    // markers can take the multi-event path. Apply them in forward order.
    let mut stmt = db.prepare_cached(
        "SELECT node, seq, action FROM events WHERE card = ?1
         ORDER BY millis DESC, counter DESC, node DESC, seq DESC LIMIT ?2",
    )?;
    let mut rows = stmt.query(params![card, tail.last - tail.first + 1])?;
    let mut actions = Vec::new();
    for expected in (tail.first..=tail.last).rev() {
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        if row.get_ref(0)?.as_str()? != tail.node || row.get::<_, i64>(1)? != expected {
            return Ok(None);
        }
        let action = serde_json::from_str(row.get_ref(2)?.as_str()?)?;
        if !can_extend(card, &current, &action) {
            return Ok(None);
        }
        if tail.first == tail.last {
            return Ok(replay_action(card, Some(current), &action));
        }
        actions.push(action);
    }
    for action in actions.iter().rev() {
        let Some(updated) = replay_action(card, Some(current), action) else {
            return Ok(None);
        };
        current = updated;
    }
    Ok(Some(current))
}

fn can_extend(card: &str, current: &Value, action: &Value) -> bool {
    if let Some(repo) = card.strip_prefix("sync:") {
        let Some(at) = action["at"].as_str() else {
            return false;
        };
        return crate::validate_repo(repo).is_ok()
            && current["kind"] == "sync"
            && at.parse::<DateTime<Utc>>().is_ok()
            && *action
                == serde_json::json!({"op":"github","fields":{"kind":"sync","last_sync":at},"at":at});
    }
    matches!(current["kind"].as_str(), Some("request" | "issue" | "pr"))
        && current["generation"].is_u64()
        && current["thread"].is_array()
        && current["attachments"].is_array()
        && current.get("pr_conflict").is_none()
        && current["approval_hash"] == crate::approval_hash(current)
}

// Check both sides of the write: a repository marker may replace a visible
// card or remove a feed selector or a pending attachment from an older row.
pub(super) fn plain_sync_update(
    db: &Connection,
    card: &str,
    current: Option<&Value>,
) -> Result<bool> {
    let plain = |row: &Value| {
        row["id"] == card
            && row["kind"] == "sync"
            && row["last_sync"].is_string()
            && row["last_sync"] == row["updated_at"]
            && row["created_feed"].is_null()
            && row["holder"].is_null()
            && row["pr"].is_null()
            && row["pr_repo"].is_null()
            && row["attachments"].as_array().is_some_and(Vec::is_empty)
    };
    if !current.is_some_and(plain) {
        return Ok(false);
    }
    let previous: Option<String> = db
        .prepare_cached("SELECT value FROM cards WHERE id = ?1")?
        .query_row([card], |row| row.get(0))
        .optional()?;
    Ok(previous.is_none_or(|text| serde_json::from_str(&text).is_ok_and(|row| plain(&row))))
}

fn touches_attachments(db: &Connection, card: &str, current: Option<&Value>) -> Result<bool> {
    if current.is_some_and(|row| {
        row["attachments"]
            .as_array()
            .is_some_and(|files| !files.is_empty())
    }) {
        return Ok(true);
    }
    // The previous row may have lost its last attachment. Probe the partial
    // index without decoding the body.
    Ok(db
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM cards INDEXED BY cards_with_attachments
         WHERE id = ?1 AND json_array_length(value, '$.attachments') > 0)",
        )?
        .query_row([card], |row| row.get(0))?)
}

fn write_card(tx: &Transaction<'_>, card: &str, current: Option<&Value>) -> Result<()> {
    if let Some(value) = current {
        tx.prepare_cached(
            "INSERT INTO cards (id, value) VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET value = excluded.value",
        )?
        .execute(params![card, value.to_string()])?;
    } else {
        tx.prepare_cached("DELETE FROM cards WHERE id = ?1")?
            .execute([card])?;
    }
    Ok(())
}
