//! A node's sequence number is its replication cursor. The HLC orders events
//! across nodes, including events learned via a third computer.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::{Result, ensure};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_EVENTS: usize = 256;
// Leave room in the 32 MiB network frame for presence and protocol fields.
const MAX_DELTA: usize = 24 * 1024 * 1024;
const MAX_EVENT: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Stamp {
    pub millis: i64,
    pub counter: u32,
    pub node: String,
}

impl Stamp {
    fn tick(&mut self) -> Self {
        let now = Utc::now().timestamp_millis();
        if now > self.millis {
            self.millis = now;
            self.counter = 0;
        } else if let Some(next) = self.counter.checked_add(1) {
            self.counter = next;
        } else {
            self.millis += 1;
            self.counter = 0;
        }
        self.clone()
    }

    fn observe(&mut self, other: &Self) {
        if (other.millis, other.counter) > (self.millis, self.counter) {
            self.millis = other.millis;
            self.counter = other.counter;
        }
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Event {
    stamp: Stamp,
    seq: i64,
    card: String,
    action: Value,
}

pub struct Store {
    db: Connection,
    clock: Stamp,
}

impl Store {
    pub fn open(path: &Path, node_id: &str) -> Result<Self> {
        ensure!(!node_id.is_empty(), "missing node ID");
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS events (
                node TEXT NOT NULL, seq INTEGER NOT NULL CHECK(seq > 0),
                millis INTEGER NOT NULL, counter INTEGER NOT NULL,
                card TEXT NOT NULL, action TEXT NOT NULL,
                PRIMARY KEY (node, seq)
             ) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS card_history
                ON events (card, millis, counter, node, seq);
             CREATE TABLE IF NOT EXISTS received (
                node TEXT PRIMARY KEY, seq INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS cards (
                id TEXT PRIMARY KEY, value TEXT NOT NULL
             );",
        )?;
        // Match github_id and same across active cards. Keep this derived
        // conflict out of the single-card replay so a release or relink clears
        // it immediately without erasing any conflict on the card itself.
        const HELD_PR: &str = "CASE WHEN json_type(value, '$.holder') = 'object' THEN
            CASE json_extract(value, '$.kind')
              WHEN 'pr' THEN id
              WHEN 'issue' THEN 'gh:' || lower(coalesce(json_extract(value, '$.pr_repo'),
                  json_extract(value, '$.repo'))) || '#' || json_extract(value, '$.pr')
            END END";
        db.execute_batch(&format!(
            "CREATE INDEX IF NOT EXISTS held_pr ON cards ({HELD_PR}) WHERE {HELD_PR} IS NOT NULL;
             CREATE TEMP VIEW linked_cards AS
                SELECT id, value, {HELD_PR} AS pr,
                       json_extract(value, '$.holder.node_id', '$.holder.provider', '$.holder.session') AS actor
                FROM cards;
             CREATE TEMP VIEW current_cards AS
                SELECT a.id, CASE WHEN a.pr IS NOT NULL AND EXISTS (
                    SELECT 1 FROM linked_cards b WHERE b.pr = a.pr AND b.actor <> a.actor
                ) THEN json_set(a.value, '$.conflict', json('true'), '$.pr_conflict', json('true'))
                ELSE a.value END AS value FROM linked_cards a;"
        ))?;
        // Keep ticking beyond the last event even after a clock rollback or a
        // restart following a sync with a machine whose clock is ahead.
        let (millis, counter) = db
            .query_row(
                "SELECT millis, counter FROM events ORDER BY millis DESC, counter DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .unwrap_or_default();
        Ok(Self {
            db,
            clock: Stamp {
                millis,
                counter,
                node: node_id.to_owned(),
            },
        })
    }

    pub fn stamp(&mut self) -> Stamp {
        self.clock.tick()
    }

    pub fn observe(&mut self, stamp: &Stamp) {
        if DateTime::from_timestamp_millis(stamp.millis).is_some() {
            self.clock.observe(stamp);
        }
    }

    pub fn append(&mut self, card: &str, action: Value) -> Result<()> {
        self.append_many([(card.to_owned(), action)])
    }

    pub fn append_many(&mut self, items: impl IntoIterator<Item = (String, Value)>) -> Result<()> {
        let tx = self.db.transaction()?;
        let start = cursor(&tx, &self.clock.node)? + 1;
        for (seq, (card, action)) in (start..).zip(items) {
            // A winning proposal may wait for votes while a disconnected
            // competitor commits, edits and even releases its own claim.
            // Order the claim at the HLC of its observed base, before those
            // losing edits, even when it commits later.
            let stamp = if action["op"] == "claim" {
                let proposed: Stamp = serde_json::from_value(action["stamp"].clone())?;
                ensure!(proposed.node == self.clock.node, "claim from another node");
                ensure!(
                    DateTime::from_timestamp_millis(proposed.millis).is_some(),
                    "invalid claim clock"
                );
                self.clock.observe(&proposed);
                proposed
            } else {
                self.clock.tick()
            };
            let event = Event {
                stamp,
                seq,
                card,
                action,
            };
            insert(&tx, &event, false)?;
        }
        materialize(tx, [self.clock.node.as_str()])
    }

    pub fn get(&self, card: &str) -> Result<Option<Value>> {
        let data: Option<String> = self
            .db
            .query_row(
                "SELECT value FROM current_cards WHERE id = ?1",
                [card],
                |row| row.get(0),
            )
            .optional()?;
        Ok(data.map(|text| serde_json::from_str(&text)).transpose()?)
    }

    pub fn cards(&self) -> Result<Vec<Value>> {
        let mut stmt = self
            .db
            .prepare("SELECT value FROM current_cards ORDER BY id")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    fn cursors(&self) -> Result<BTreeMap<String, i64>> {
        let mut stmt = self.db.prepare("SELECT node, seq FROM received")?;
        Ok(stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn summary(&self) -> Result<Value> {
        Ok(serde_json::to_value(self.cursors()?)?)
    }

    pub fn delta(&self, summary: &Value) -> Result<Value> {
        let peer: BTreeMap<String, i64> = serde_json::from_value(summary.clone())?;
        let mut stmt = self.db.prepare(
            "SELECT seq, millis, counter, card, action FROM events
             WHERE node = ?1 AND seq > ?2 AND seq <= ?3 ORDER BY seq",
        )?;
        let mut events = Vec::new();
        let mut bytes = 2;
        'nodes: for (node, end) in self.cursors()? {
            let start = peer.get(&node).copied().unwrap_or(0);
            if start >= end {
                continue;
            }
            let mut rows = stmt.query(params![node, start, end])?;
            while let Some(row) = rows.next()? {
                let event = Event {
                    stamp: Stamp {
                        millis: row.get(1)?,
                        counter: row.get(2)?,
                        node: node.clone(),
                    },
                    seq: row.get(0)?,
                    card: row.get(3)?,
                    action: serde_json::from_str(&row.get::<_, String>(4)?)?,
                };
                bytes += serde_json::to_vec(&event)?.len() + 1;
                if bytes > MAX_DELTA {
                    break 'nodes;
                }
                events.push(serde_json::to_value(event)?);
                if events.len() >= MAX_EVENTS {
                    break 'nodes;
                }
            }
        }
        Ok(Value::Array(events))
    }

    pub fn apply(&mut self, delta: Value) -> Result<()> {
        let events: Vec<Event> = serde_json::from_value(delta)?;
        if events.is_empty() {
            return Ok(());
        }
        let mut next = self.clock.clone();
        let tx = self.db.transaction()?;
        let mut nodes = BTreeSet::new();
        for event in events {
            insert(&tx, &event, event.stamp.node == next.node)?;
            next.observe(&event.stamp);
            nodes.insert(event.stamp.node);
        }
        materialize(tx, nodes.iter().map(String::as_str))?;
        self.clock = next;
        Ok(())
    }
}

fn cursor(tx: &Transaction<'_>, node: &str) -> Result<i64> {
    Ok(tx
        .query_row("SELECT seq FROM received WHERE node = ?1", [node], |row| {
            row.get(0)
        })
        .optional()?
        .unwrap_or(0))
}

fn insert(tx: &Transaction<'_>, event: &Event, local_echo: bool) -> Result<()> {
    let stamp = &event.stamp;
    ensure!(
        !stamp.node.is_empty()
            && !event.card.is_empty()
            && event.seq > 0
            && DateTime::from_timestamp_millis(stamp.millis).is_some()
            && event.action["op"].is_string(),
        "invalid replication event"
    );
    if event.action["op"] == "claim" {
        ensure!(
            event.action["stamp"] == serde_json::to_value(stamp)?,
            "claim and event clocks differ"
        );
    }
    ensure!(
        serde_json::to_vec(event)?.len() <= MAX_EVENT,
        "event exceeds 16 MiB"
    );
    let encoded = event.action.to_string();
    let changed = tx.execute(
        "INSERT INTO events (node, seq, millis, counter, card, action)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(node, seq) DO NOTHING",
        params![
            stamp.node,
            event.seq,
            stamp.millis,
            stamp.counter,
            event.card,
            encoded
        ],
    )?;
    if changed == 0 {
        // Replay is normal. Reusing a sequence with different content suggests
        // that an old backup has been restored or a node ID has been copied.
        let same = tx.query_row(
            "SELECT millis, counter, card, action FROM events WHERE node = ?1 AND seq = ?2",
            params![stamp.node, event.seq],
            |row| {
                Ok(row.get::<_, i64>(0)? == stamp.millis
                    && row.get::<_, u32>(1)? == stamp.counter
                    && row.get::<_, String>(2)? == event.card
                    && row.get::<_, String>(3)? == encoded)
            },
        )?;
        ensure!(same, "conflicting sequence for node {}", stamp.node);
    } else {
        ensure!(!local_echo, "peer created an event under our node ID");
    }
    Ok(())
}

/// Only expose a contiguous prefix. Filling a gap can make events for several
/// cards visible, including cards absent from the current packet.
fn materialize<'a>(tx: Transaction<'_>, nodes: impl IntoIterator<Item = &'a str>) -> Result<()> {
    let mut dirty = BTreeSet::new();
    for node in nodes {
        let old = cursor(&tx, node)?;
        let mut seq = old;
        let mut stmt =
            tx.prepare("SELECT seq, card FROM events WHERE node = ?1 AND seq > ?2 ORDER BY seq")?;
        let mut rows = stmt.query(params![node, old])?;
        while let Some(row) = rows.next()? {
            if row.get::<_, i64>(0)? != seq + 1 {
                break;
            }
            seq += 1;
            dirty.insert(row.get::<_, String>(1)?);
        }
        if seq > old {
            tx.execute(
                "INSERT INTO received (node, seq) VALUES (?1, ?2)
                 ON CONFLICT(node) DO UPDATE SET seq = excluded.seq",
                params![node, seq],
            )?;
        }
    }
    // Late events may sort before those already materialized. Replaying just
    // the affected cards keeps reductions independent of arrival order.
    for card in dirty {
        let mut stmt = tx.prepare_cached(
            "SELECT e.action FROM events e JOIN received r ON e.node = r.node
             WHERE e.card = ?1 AND e.seq <= r.seq ORDER BY e.millis, e.counter, e.node, e.seq",
        )?;
        let mut current = None;
        for action in stmt.query_map([&card], |row| row.get::<_, String>(0))? {
            current = crate::reduce(&card, current, &serde_json::from_str(&action?)?);
        }
        if let Some(value) = current {
            tx.execute(
                "INSERT INTO cards (id, value) VALUES (?1, ?2)
                 ON CONFLICT(id) DO UPDATE SET value = excluded.value",
                params![card, value.to_string()],
            )?;
        } else {
            tx.execute("DELETE FROM cards WHERE id = ?1", [&card])?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn memory(node: &str) -> Result<Store> {
        Store::open(Path::new(":memory:"), node)
    }

    fn create(title: &str) -> Value {
        json!({"op":"create","fields":{"title":title,"kind":"request"},"at":"2026-12-01T00:00:00Z"})
    }

    fn patch(title: &str) -> Value {
        json!({"op":"patch","fields":{"title":title},"at":"2026-12-02T00:00:00Z"})
    }

    #[test]
    fn gap_survives_restart_and_releases_all_affected_cards() -> Result<()> {
        let mut source = memory("win")?;
        source.append("R1", create("Hello"))?;
        source.append("R1", patch("Hi"))?;
        source.append("R2", create("Build on Mac"))?;
        let all = source.delta(&json!({}))?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state.sqlite");
        {
            let mut dest = Store::open(&path, "mac")?;
            dest.apply(json!([all[2], all[0]]))?;
            assert_eq!(dest.summary()?, json!({"win":1}));
            assert_eq!(dest.get("R1")?.unwrap()["title"], "Hello");
            assert_eq!(dest.get("R2")?, None);
            assert_eq!(dest.delta(&json!({}))?, json!([all[0]]));
        }
        let mut dest = Store::open(&path, "mac")?;
        dest.apply(json!([all[1]]))?;
        assert_eq!(dest.summary()?, json!({"win":3}));
        assert_eq!(dest.get("R1")?.unwrap()["title"], "Hi");
        assert_eq!(dest.get("R2")?.unwrap()["title"], "Build on Mac");
        dest.apply(all.clone())?;
        assert_eq!(dest.cards()?, source.cards()?);
        assert_eq!(dest.delta(&json!({}))?, all);
        assert_eq!(source.delta(&dest.summary()?)?, json!([]));
        Ok(())
    }

    #[test]
    fn reordered_concurrent_edits_converge_by_node_id() -> Result<()> {
        let mut origin = memory("origin")?;
        origin.append("R1", create("Hello"))?;
        let initial = origin.delta(&json!({}))?;
        let mut left = memory("a")?;
        let mut right = memory("b")?;
        left.apply(initial.clone())?;
        right.apply(initial)?;
        // Force equal HLC physical and logical components on both writers.
        let future = Stamp {
            millis: Utc::now().timestamp_millis() + 60_000,
            counter: 9,
            node: "c".into(),
        };
        left.observe(&future);
        right.observe(&future);
        left.append("R1", patch("first"))?;
        right.append("R1", patch("second"))?;
        let a = left.delta(&right.summary()?)?;
        let b = right.delta(&left.summary()?)?;
        right.apply(a)?;
        left.apply(b)?;
        assert_eq!(left.cards()?, right.cards()?);
        assert_eq!(left.get("R1")?.unwrap()["title"], "second");
        Ok(())
    }

    #[test]
    fn rejected_batch_advances_neither_frontier_nor_card() -> Result<()> {
        let mut source = memory("a")?;
        let mut dest = memory("b")?;
        source.append("R1", create("Hello"))?;
        let first = source.delta(&json!({}))?;
        dest.apply(first.clone())?;
        source.append("R1", patch("edited"))?;
        let mut invalid = first[0].clone();
        invalid["action"] = patch("collision");
        let next = source.delta(&dest.summary()?)?;
        assert!(dest.apply(json!([next[0], invalid])).is_err());
        assert_eq!(dest.summary()?, json!({"a":1}));
        assert_eq!(dest.delta(&json!({}))?, first);
        assert_eq!(dest.get("R1")?.unwrap()["title"], "Hello");
        let mut forged = next[0].clone();
        forged["stamp"]["node"] = json!("b");
        assert!(dest.apply(json!([forged])).is_err());
        dest.apply(next)?;
        assert_eq!(dest.cards()?, source.cards()?);
        Ok(())
    }

    #[test]
    fn stamp_and_sequence_survive_reopening_a_skewed_clock() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state.sqlite");
        let mut source = Store::open(&path, "a")?;
        let remote = Stamp {
            millis: Utc::now().timestamp_millis() + 60_000,
            counter: 1,
            node: "z".to_owned(),
        };
        source.observe(&remote);
        source.append("R1", create("Hello"))?;
        let before: Stamp = serde_json::from_value(source.delta(&json!({}))?[0]["stamp"].clone())?;
        assert!(before > remote);
        drop(source);
        let mut source = Store::open(&path, "a")?;
        assert!(source.stamp() > before);
        source.append("R1", patch("Hi"))?;
        assert_eq!(source.summary()?, json!({"a":2}));
        Ok(())
    }

    #[test]
    fn pr_conflicts_follow_links_without_overwriting_card_conflicts() -> Result<()> {
        let mut a = memory("a")?;
        let mut b = memory("b")?;
        let mut c = memory("c")?;
        let claim = |store: &mut Store, id: &str, repo: &str| -> Result<()> {
            let stamp = store.stamp();
            store.append(
                id,
                json!({
                    "op":"claim", "stamp":stamp, "base":0,
                    "holder":{"node_id":stamp.node, "provider":"codex", "session":"work"},
                    "fields":{"kind":"issue", "repo":"org/issues", "pr":34, "pr_repo":repo}
                }),
            )
        };
        let first = "gh:org/issues#12";
        let second = "gh:org/issues#13";
        let third = "gh:org/issues#14";
        claim(&mut a, first, "Org/Repo")?;
        claim(&mut a, second, "org/repo")?;
        claim(&mut b, third, "org/other")?;
        let base = a.delta(&json!({}))?;
        b.apply(base.clone())?;
        assert!(b.cards()?.iter().all(|card| card["conflict"] == false));

        b.append(third, json!({"op":"patch","fields":{"pr_repo":"org/repo"}}))?;
        let packet = b.delta(&a.summary()?)?;
        a.apply(json!([packet[1]]))?;
        assert_eq!(a.get(first)?.unwrap()["conflict"], false);
        a.apply(packet.clone())?;
        a.apply(packet)?;
        assert!(a.cards()?.iter().all(|card| card["conflict"] == true));
        assert_eq!(a.cards()?, b.cards()?);

        c.apply(base)?;
        claim(&mut c, first, "org/repo")?;
        a.apply(c.delta(&a.summary()?)?)?;
        b.append(third, json!({"op":"patch","fields":{"pr":35}}))?;
        a.apply(b.delta(&a.summary()?)?)?;
        let card = a.get(first)?.unwrap();
        assert_eq!(card["conflict"], true);
        assert_eq!(card["other_claimants"].as_array().unwrap().len(), 1);
        assert_eq!(a.get(second)?.unwrap()["conflict"], false);
        assert_eq!(a.get(third)?.unwrap()["conflict"], false);
        Ok(())
    }

    #[test]
    fn standalone_pr_conflicts_are_visible_in_existing_databases() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state.sqlite");
        let pr = "gh:org/repo#34";
        let issue = "gh:org/repo#12";
        {
            let db = Connection::open(&path)?;
            db.execute_batch("CREATE TABLE cards (id TEXT PRIMARY KEY, value TEXT NOT NULL)")?;
            for (id, kind, session) in [(pr, "pr", "x"), (issue, "issue", "y")] {
                let card = json!({"id":id, "repo":"org/repo", "kind":kind, "conflict":false,
                    "pr":(kind == "issue").then_some(34), "holder":{"session":session}});
                db.execute(
                    "INSERT INTO cards VALUES (?1, ?2)",
                    params![id, card.to_string()],
                )?;
            }
        }
        let db = Store::open(&path, "desk")?;
        for id in [pr, issue] {
            assert_eq!(db.get(id)?.unwrap()["conflict"], true);
        }
        Ok(())
    }

    #[test]
    fn delta_resumes_after_a_bounded_packet() -> Result<()> {
        let mut source = memory("win")?;
        source.append_many((1..=MAX_EVENTS + 1).map(|n| (format!("R{n}"), create("Test"))))?;
        let mut dest = memory("mac")?;
        dest.apply(source.delta(&dest.summary()?)?)?;
        assert_eq!(dest.cards()?.len(), MAX_EVENTS);
        dest.apply(source.delta(&dest.summary()?)?)?;
        assert_eq!(source.cards()?, dest.cards()?);
        Ok(())
    }
}
