//! A node's sequence number is its replication cursor. The HLC orders events
//! across nodes, including events learned via a third computer.
mod page;
mod replay;
pub use page::PageCandidates;

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

use anyhow::{Result, ensure};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use replay::materialize;

const MAX_EVENTS: usize = 256;
// Leave room in the 32 MiB network frame for presence and protocol fields.
const MAX_DELTA: usize = 24 * 1024 * 1024;
const MAX_EVENT: usize = 16 * 1024 * 1024;

// Select IDs on the base table so derived PR conflicts are evaluated only
// for the requested repository, even when the other claimant is elsewhere.
const REPO_CARDS: &str = "
    SELECT value FROM current_cards WHERE id IN (
        SELECT id FROM cards WHERE json_extract(value, '$.repo') COLLATE NOCASE = ?1
        UNION ALL
        SELECT id FROM cards WHERE ?2 AND json_extract(value, '$.kind') = 'sync'
            AND json_extract(value, '$.created_feed') IS NOT NULL
    ) ORDER BY id";

// Match addressed(): missing and non-string fields impose no restriction.
// Use exactly the same expressions in the destination index and its lookups.
fn destination_keys(path: &str) -> [String; 3] {
    ["node", "os", "provider"].map(|key| {
        format!(
            "CASE WHEN json_type(value, '{path}.{key}') = 'text'
                 THEN json_extract(value, '{path}.{key}') ELSE '' END"
        )
    })
}

fn destination_match(path: &str) -> String {
    let [node, os, provider] = destination_keys(path);
    format!(
        "{node} IN ('', 'any', ?, ?) AND {os} IN ('', 'any', ?) AND {provider} IN ('', 'any', ?)"
    )
}

fn destination_args(actor: &Value) -> [Option<&str>; 4] {
    ["node", "node_id", "os", "provider"].map(|k| actor[k].as_str())
}

const HELD_IDS: &str = "SELECT id FROM cards
    WHERE json_extract(value, '$.holder.node_id') IS ?
      AND json_extract(value, '$.holder.session') = ?
      AND json_extract(value, '$.holder.provider') IS ?";

// Index whole UTC seconds. SQLite accepts date-only strings, numeric dates and
// normalized invalid dates that chrono rejects. Leave those to retained(), as
// well as the cutoff second itself, without rounding fractional timestamps.
const DONE_TIME: &str = "CASE
    WHEN json_extract(value, '$.updated_at') GLOB '????-??-??T??:??:??*'
     AND json_extract(value, '$.updated_at') NOT GLOB '*[^0-9T:.Z+-]*'
     AND instr(json_extract(value, '$.updated_at'), char(0)) = 0
     AND substr(json_extract(value, '$.updated_at'), 12, 2) < '24'
     AND (substr(json_extract(value, '$.updated_at'), -1) = 'Z'
        OR substr(json_extract(value, '$.updated_at'), -6) GLOB '[+-]??:??')
     AND strftime('%Y-%m-%dT%H:%M:%S', substr(json_extract(value, '$.updated_at'), 1, 19))
         = substr(json_extract(value, '$.updated_at'), 1, 19)
     AND julianday(json_extract(value, '$.updated_at')) IS NOT NULL
    THEN strftime('%Y-%m-%dT%H:%M:%S', substr(json_extract(value, '$.updated_at'), 1, 19) ||
        CASE WHEN substr(json_extract(value, '$.updated_at'), -1) = 'Z'
            THEN 'Z' ELSE substr(json_extract(value, '$.updated_at'), -6) END)
    END";

fn done_ids() -> String {
    format!(
        "SELECT id FROM cards INDEXED BY completed_cards
            WHERE json_extract(value, '$.status') = 'done' AND {DONE_TIME} >= ?
         UNION ALL SELECT id FROM cards INDEXED BY completed_cards
            WHERE json_extract(value, '$.status') = 'done' AND {DONE_TIME} IS NULL"
    )
}

fn retained_ids() -> String {
    format!(
        "SELECT id FROM cards INDEXED BY unfinished_cards
            WHERE json_extract(value, '$.status') IS NOT 'done'
         UNION ALL {}",
        done_ids()
    )
}

// Intersect indexed ID sets, then restore the selectors needed by created_feeds.
// Only static predicates are joined here. All caller input is bound separately.
fn list_query<'a>(
    actor: &'a Value,
    filters: &'a Value,
    inbox: bool,
    since: &'a str,
    compact: bool,
) -> (String, Vec<Option<&'a str>>) {
    let identity = ["node_id", "session", "provider"].map(|k| actor[k].as_str());
    let destination = destination_args(actor);
    let mut queries = Vec::new();
    let mut args = Vec::new();
    if filters["mine"] == true {
        queries.push(HELD_IDS.to_owned());
        args.extend(identity);
    } else if inbox {
        // A holder may see a conflict even without a reply. Links to other
        // PR holders are resolved by current_cards, outside the ID filter.
        queries.push(format!(
            "{HELD_IDS}
                   AND (json_array_length(value, '$.thread') > 0
                        OR json_extract(value, '$.conflict') = 1
                        OR json_extract(value, '$.kind') = 'pr'
                        OR json_extract(value, '$.pr') IS NOT NULL)
             UNION ALL SELECT id FROM cards
                 WHERE json_extract(value, '$.creator.node_id') IS ?
                   AND json_extract(value, '$.creator.session') = ?
                   AND json_extract(value, '$.creator.provider') IS ?
                   AND json_array_length(value, '$.thread') > 0
             UNION ALL SELECT id FROM cards WHERE json_extract(value, '$.conflict') = 1
                   AND EXISTS (
                       SELECT 1 FROM json_each(cards.value, '$.other_claimants') AS other
                       WHERE other.type = 'object'
                         AND json_extract(other.value, '$.node_id') IS ?
                         AND json_extract(other.value, '$.session') = ?
                         AND json_extract(other.value, '$.provider') IS ?
                   )
             UNION ALL SELECT id FROM cards INDEXED BY pending_destinations
                 WHERE json_extract(value, '$.kind') = 'request'
                   AND json_extract(value, '$.status') = 'todo'
                   AND json_extract(value, '$.approved') = 1 AND {}
             UNION ALL SELECT id FROM cards INDEXED BY approved_handoffs
                 WHERE json_extract(value, '$.handoff.approved') = 1 AND {}",
            destination_match("$.to"),
            destination_match("$.handoff.to")
        ));
        args.extend(identity); // holder
        args.extend(identity); // creator
        args.extend(identity); // losing claimant
        args.extend(destination); // request
        args.extend(destination); // handoff
    }
    if let Some(repo) = filters["repo"].as_str().filter(|s| !s.is_empty()) {
        queries.push(
            "SELECT id FROM cards WHERE json_extract(value, '$.repo') COLLATE NOCASE = ?".into(),
        );
        args.push(Some(repo));
    }
    let column = filters["column"].as_str();
    if let Some(status) = column.filter(|s| *s != "done") {
        queries.push("SELECT id FROM cards WHERE json_extract(value, '$.status') = ?".into());
        args.push(Some(status));
    }
    if filters["to_me"] == true {
        queries.push(format!(
            "SELECT id FROM cards WHERE {}",
            destination_match("$.to")
        ));
        args.extend(destination);
    }
    let mut ids = queries.join(" INTERSECT ");
    if column.is_none_or(|status| status == "done") {
        args.push(Some(since));
        if inbox || filters["mine"] == true {
            // An empty inbox or owner lookup must not walk the entire live
            // board. Check the timestamps of the indexed matches directly.
            let status = if column.is_some() {
                "json_extract(value, '$.status') = 'done' AND"
            } else {
                "json_extract(value, '$.status') IS NOT 'done' OR"
            };
            ids = format!(
                "SELECT id FROM cards WHERE id IN ({ids})
                           AND ({status} ({DONE_TIME} < ?) IS NOT TRUE)"
            );
        } else {
            let live = if column.is_some() {
                done_ids()
            } else {
                retained_ids()
            };
            ids = if ids.is_empty() {
                live
            } else {
                // Keep the entire UNION inside the intersection.
                format!("{ids} INTERSECT SELECT id FROM ({live})")
            };
        }
    }
    let projection = if compact {
        "json_set(json_remove(value, '$.thread', '$.body'), '$.thread_count',
                  coalesce(json_array_length(value, '$.thread'), 0))"
    } else {
        "value"
    };
    let sql = format!(
        "SELECT {projection} FROM current_cards WHERE id IN (
            {ids}
            UNION ALL SELECT id FROM cards WHERE json_extract(value, '$.kind') = 'sync'
                AND json_extract(value, '$.created_feed') IS NOT NULL
        ) ORDER BY id"
    );
    (sql, args)
}

// Manual refresh can close outstanding issues and reopen completed issues
// from a Created feed. Keep the predicate in sync with refresh_issue_ids.
const REFRESH_ISSUES: &str = "
    SELECT value FROM current_cards WHERE id IN (
        SELECT id FROM cards WHERE json_extract(value, '$.kind') = 'issue'
          AND (json_extract(value, '$.status') IS NOT 'done'
               OR json_extract(value, '$.created_feed') IS NOT NULL)
    ) ORDER BY id";

// Include unclaimed aliases, unlike the links used to derive conflicts.
// Use the original JSON digits so a u64 need not fit in a SQLite integer.
const PR_CARDS: &str = "
    SELECT value FROM current_cards WHERE id IN (
        SELECT id FROM pr_aliases WHERE alias = ?1
        UNION ALL SELECT ?1 WHERE ?2
    ) AND (NOT ?2 OR json_type(value, '$.holder') = 'object')
    ORDER BY id";

// Resolve links at read time: a change to a different card can create or
// remove a conflict. Feed selectors are needed by the normal visibility check.
fn hook_cards() -> String {
    format!(
        "
    SELECT value FROM current_cards WHERE id IN (
        SELECT id FROM cards INDEXED BY pending_destinations
         WHERE json_extract(value, '$.kind') = 'request'
           AND json_extract(value, '$.status') = 'todo'
           AND json_extract(value, '$.approved') = 1 AND {}
        UNION ALL
        SELECT id FROM cards WHERE json_extract(value, '$.conflict') = 1
        UNION ALL
        SELECT a.id FROM linked_cards a
        WHERE a.id IN (SELECT id FROM cards INDEXED BY held_pr WHERE {HELD_PR} IS NOT NULL)
          AND EXISTS (SELECT 1 FROM linked_cards b WHERE b.pr = a.pr AND b.actor <> a.actor)
        UNION ALL
        SELECT id FROM cards WHERE json_extract(value, '$.kind') = 'sync'
            AND json_extract(value, '$.created_feed') IS NOT NULL
    ) ORDER BY id",
        destination_match("$.to")
    )
}

// Keep each holder lookup on a two-column index. UNION deduplicates
// matches across run, session, creator and losing claims.
const REBIND_IDS: &str = "
    SELECT id FROM cards
    WHERE json_extract(value, '$.holder.node_id') = ?1
      AND json_extract(value, '$.holder.run_id') = ?2
    UNION
    SELECT id FROM cards
    WHERE json_extract(value, '$.holder.node_id') = ?1
      AND json_extract(value, '$.holder.session') = ?3
    UNION
    SELECT id FROM cards
    WHERE json_extract(value, '$.creator.node_id') = ?1
      AND json_extract(value, '$.creator.run_id') = ?2
      AND json_extract(value, '$.creator.session') = ?2
      AND ?2 != ?3
    UNION
    SELECT id FROM cards
    WHERE json_extract(value, '$.conflict') = 1
      AND ?2 != ?3
      AND EXISTS (
          SELECT 1 FROM json_each(cards.value, '$.other_claimants') AS claimant
          WHERE json_extract(claimant.value, '$.node_id') = ?1
            AND json_extract(claimant.value, '$.run_id') = ?2
            AND json_extract(claimant.value, '$.session') = ?2
      )
    ORDER BY id";

// Expiry historically matches launch reservations by run alone.
const STARTING_IDS: &str = "
    SELECT id FROM cards
    WHERE json_extract(value, '$.holder.state') = 'starting'
      AND json_extract(value, '$.holder.run_id') = ?1
    ORDER BY id";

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

// Include events beyond a replication gap, even before they affect a card.
const LATEST_STAMP: &str =
    "SELECT millis, counter FROM events ORDER BY millis DESC, counter DESC LIMIT 1";

// The first valid holder in card order wins when several cards share a run.
const RESTORE_HOLDERS: &str = "
    SELECT value -> '$.holder' FROM cards
    LEFT JOIN ended_runs ON ended_runs.node = ?1
        AND ended_runs.run_id = json_extract(value, '$.holder.run_id')
    WHERE json_extract(value, '$.holder.node_id') = ?1
      AND ended_runs.run_id IS NULL
    ORDER BY id";

struct JsonBytes(usize);

impl io::Write for JsonBytes {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Event {
    // Both directions have the compact action JSON already. Count only the
    // envelope, including escaped IDs, then replace its null placeholder.
    fn encoded_len(&self, action: &str) -> serde_json::Result<usize> {
        debug_assert!(self.action.is_null());
        let mut size = JsonBytes(0);
        serde_json::to_writer(&mut size, self)?;
        Ok(size.0 - b"null".len() + action.len())
    }
}

#[derive(Default)]
struct Revisions {
    cards: u64,
    attachments: u64,
}

// Match github_id and same across active cards. Keep this derived
// conflict out of the single-card replay so a release or relink clears
// it immediately without erasing any conflict on the card itself.
const ALIAS: &str = "CASE WHEN json_type(value, '$.pr') = 'integer' THEN
    'gh:' || lower(CASE WHEN json_type(value, '$.pr_repo') = 'text'
        THEN json_extract(value, '$.pr_repo') ELSE json_extract(value, '$.repo') END)
    || '#' || (value -> '$.pr') END";
const HELD_PR: &str = "CASE WHEN json_type(value, '$.holder') = 'object' THEN
    CASE json_extract(value, '$.kind')
      WHEN 'pr' THEN id
      WHEN 'issue' THEN 'gh:' || lower(coalesce(json_extract(value, '$.pr_repo'),
          json_extract(value, '$.repo'))) || '#' || json_extract(value, '$.pr')
    END END";

const ALL_CARDS: &str = "SELECT value FROM current_cards ORDER BY id";

fn create_card_views(db: &Connection) -> Result<()> {
    db.execute_batch(&format!("CREATE TEMP VIEW pr_aliases AS SELECT id, {ALIAS} AS alias FROM cards;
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
    Ok(())
}

fn query_cards(db: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<Vec<Value>> {
    let mut stmt = db.prepare_cached(sql)?;
    let rows = stmt.query_map(params, |row| row.get::<_, String>(0))?;
    rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
}

/// Restrict full card reads before deriving conflicts. Visibility, unread
/// replies and the final filter checks still belong to the caller.
fn list_candidates(
    db: &Connection,
    actor: &Value,
    filters: &Value,
    inbox: bool,
    since: DateTime<Utc>,
    compact: bool,
) -> Result<Vec<Value>> {
    let since = since.format("%Y-%m-%dT%H:%M:%S").to_string();
    let (sql, args) = list_query(actor, filters, inbox, &since, compact);
    query_cards(db, &sql, rusqlite::params_from_iter(args))
}

/// One pinned WAL read. Consuming it releases the read transaction before
/// filtering, formatting or sending the response.
pub struct BoardSnapshot(Connection);

impl BoardSnapshot {
    pub fn monitored_cards(self, repo: &str) -> Result<Vec<Value>> {
        create_card_views(&self.0)?;
        query_cards(&self.0, REPO_CARDS, params![repo, false])
    }

    pub fn issue_refresh_candidates(self) -> Result<Vec<Value>> {
        create_card_views(&self.0)?;
        query_cards(&self.0, REFRESH_ISSUES, [])
    }

    /// Newest first. Avoid loading threads and attachments for a background poll.
    pub fn missing_closure_times(self, since: DateTime<Utc>) -> Result<Vec<Value>> {
        query_cards(
            &self.0,
            "SELECT json_object('id', id, 'repo', json_extract(value, '$.repo'),
                    'number', json_extract(value, '$.number'),
                    'generation', json_extract(value, '$.generation'),
                    'updated_at', json_extract(value, '$.updated_at'))
             FROM cards INDEXED BY missing_closure_times
             WHERE json_extract(value, '$.kind') = 'issue'
               AND json_extract(value, '$.status') = 'done'
               AND json_extract(value, '$.closed_at') IS NULL
               AND julianday(json_extract(value, '$.updated_at')) >= julianday(?1)
             ORDER BY julianday(json_extract(value, '$.updated_at')) DESC, id",
            [since.to_rfc3339()],
        )
    }

    pub fn cards(
        self,
        actor: &Value,
        filters: &Value,
        inbox: bool,
        since: DateTime<Utc>,
        compact: bool,
    ) -> Result<Vec<Value>> {
        create_card_views(&self.0)?;
        list_candidates(&self.0, actor, filters, inbox, since, compact)
    }
}

pub struct Store {
    path: PathBuf,
    db: Connection,
    clock: Stamp,
    revisions: Revisions,
}

impl Store {
    pub fn open(path: &Path, node_id: &str) -> Result<Self> {
        ensure!(!node_id.is_empty(), "missing node ID");
        let db = Connection::open(path)?;
        // Keep write and replay statements hot alongside the indexed board queries.
        db.set_prepared_statement_cache_capacity(64);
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
             CREATE INDEX IF NOT EXISTS event_clock ON events (millis, counter);
             CREATE TABLE IF NOT EXISTS received (
                node TEXT PRIMARY KEY, seq INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS cards (
                id TEXT PRIMARY KEY, value TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS rebind_holder ON cards (
                json_extract(value, '$.holder.node_id'), json_extract(value, '$.holder.run_id'),
                json_extract(value, '$.holder.session'), id
             ) WHERE json_extract(value, '$.holder.node_id') IS NOT NULL;
             CREATE INDEX IF NOT EXISTS rebind_session ON cards (
                json_extract(value, '$.holder.node_id'), json_extract(value, '$.holder.session'), id
             ) WHERE json_extract(value, '$.holder.session') IS NOT NULL;
             CREATE INDEX IF NOT EXISTS creator_session ON cards (
                json_extract(value, '$.creator.node_id'), json_extract(value, '$.creator.session'), id
             ) WHERE json_extract(value, '$.creator.session') IS NOT NULL;
             CREATE INDEX IF NOT EXISTS card_status ON cards (json_extract(value, '$.status'), id);
             CREATE INDEX IF NOT EXISTS unfinished_cards ON cards(
                id, json_extract(value, '$.status'), json_extract(value, '$.kind'),
                json_type(value, '$.approved'), json_extract(value, '$.created_feed')
             )
                WHERE json_extract(value, '$.status') IS NOT 'done';
             CREATE INDEX IF NOT EXISTS approved_handoffs ON cards (id)
                WHERE json_extract(value, '$.handoff.approved') = 1;
             CREATE INDEX IF NOT EXISTS starting_run ON cards (
                json_extract(value, '$.holder.run_id'), id
             ) WHERE json_extract(value, '$.holder.state') = 'starting';
             CREATE INDEX IF NOT EXISTS rebind_creator ON cards (
                json_extract(value, '$.creator.node_id'), json_extract(value, '$.creator.run_id'),
                json_extract(value, '$.creator.session'), id
             ) WHERE json_extract(value, '$.creator.node_id') IS NOT NULL;
             CREATE INDEX IF NOT EXISTS rebind_conflict ON cards (
                json_extract(value, '$.conflict'), id
             ) WHERE json_extract(value, '$.conflict') = 1;
             CREATE INDEX IF NOT EXISTS refresh_issue_ids ON cards(id)
             WHERE json_extract(value, '$.kind') = 'issue'
               AND (json_extract(value, '$.status') IS NOT 'done'
                    OR json_extract(value, '$.created_feed') IS NOT NULL);
             CREATE INDEX IF NOT EXISTS missing_closure_times ON cards (
                 julianday(json_extract(value, '$.updated_at')) DESC, id
             ) WHERE json_extract(value, '$.kind') = 'issue'
                 AND json_extract(value, '$.status') = 'done'
                 AND json_extract(value, '$.closed_at') IS NULL;
             CREATE INDEX IF NOT EXISTS card_repo ON cards (
                json_extract(value, '$.repo') COLLATE NOCASE, id
             ) WHERE json_extract(value, '$.repo') IS NOT NULL;
             CREATE INDEX IF NOT EXISTS cards_with_attachments ON cards (id)
                WHERE json_array_length(value, '$.attachments') > 0;
             CREATE INDEX IF NOT EXISTS feed_selectors ON cards (id)
                WHERE json_extract(value, '$.kind') = 'sync'
                  AND json_extract(value, '$.created_feed') IS NOT NULL;
             CREATE TABLE IF NOT EXISTS ended_runs (
                node TEXT NOT NULL, run_id TEXT NOT NULL,
                PRIMARY KEY (node, run_id)
             ) WITHOUT ROWID;",
        )?;
        let destination = destination_keys("$.to").join(", ");
        db.execute_batch(&format!(
            "CREATE INDEX IF NOT EXISTS completed_cards ON cards (
                {DONE_TIME}, id, json_type(value, '$.approved'), json_extract(value, '$.kind'),
                json_extract(value, '$.updated_at')
             ) WHERE json_extract(value, '$.status') = 'done';
             CREATE INDEX IF NOT EXISTS card_destination ON cards ({destination}, id);
             CREATE INDEX IF NOT EXISTS pending_destinations ON cards ({destination}, id)
                WHERE json_extract(value, '$.kind') = 'request'
                  AND json_extract(value, '$.status') = 'todo'
                  AND json_extract(value, '$.approved') = 1;
             CREATE INDEX IF NOT EXISTS held_pr ON cards ({HELD_PR}) WHERE {HELD_PR} IS NOT NULL;
             CREATE INDEX IF NOT EXISTS pr_alias ON cards ({ALIAS}, id) WHERE {ALIAS} IS NOT NULL;"
        ))?;
        create_card_views(&db)?;
        // Keep ticking beyond the last event even after a clock rollback or a
        // restart following a sync with a machine whose clock is ahead.
        let (millis, counter) = db
            .query_row(LATEST_STAMP, [], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?
            .unwrap_or_default();
        Ok(Self {
            path: path.to_path_buf(),
            db,
            revisions: Revisions::default(),
            clock: Stamp {
                millis,
                counter,
                node: node_id.to_owned(),
            },
        })
    }

    /// Pin the database while the caller captures live session state. BEGIN
    /// alone is deferred until the first read of the main database.
    pub fn board_snapshot(&self) -> Result<BoardSnapshot> {
        let db = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.execute_batch("BEGIN DEFERRED")?;
        db.query_row("SELECT EXISTS(SELECT 1 FROM cards)", [], |_| Ok(()))?;
        Ok(BoardSnapshot(db))
    }

    /// A session end is local to this node. Keep one marker per run outside
    /// the replicated log, even if replay temporarily hides its claims.
    pub fn end_run(&self, run_id: &str) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO ended_runs (node, run_id) VALUES (?1, ?2)",
            params![self.clock.node, run_id],
        )?;
        Ok(())
    }

    pub fn run_ended(&self, run_id: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM ended_runs WHERE node = ?1 AND run_id = ?2)",
            params![self.clock.node, run_id],
            |row| row.get(0),
        )?)
    }

    /// Read only local holders without an end marker. The session manager
    /// still validates each holder before restoring the run.
    pub fn restorable_holders(&self) -> Result<Vec<Value>> {
        query_cards(&self.db, RESTORE_HOLDERS, [&self.clock.node])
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
            insert_event(&tx, event, false)?;
        }
        materialize(tx, [self.clock.node.as_str()], &mut self.revisions)
    }

    /// Local invalidation token for the lifetime of this store. Replication
    /// still uses the complete per-node cursors, including sync timestamps.
    pub fn card_revision(&self) -> u64 {
        self.revisions.cards
    }

    /// Changes when a card with attachments is inserted, updated or removed.
    pub fn attachment_revision(&self) -> u64 {
        self.revisions.attachments
    }

    /// Prefetch only uses stored routing and approval fields. Derived PR
    /// conflicts in current_cards do not affect file eligibility.
    pub fn attachment_candidates(&self) -> Result<Vec<Value>> {
        query_cards(
            &self.db,
            "SELECT value FROM cards INDEXED BY cards_with_attachments
             WHERE json_array_length(value, '$.attachments') > 0 ORDER BY id",
            [],
        )
    }

    pub fn get(&self, card: &str) -> Result<Option<Value>> {
        let data: Option<String> = self
            .db
            .prepare_cached("SELECT value FROM current_cards WHERE id = ?1")?
            .query_row([card], |row| row.get(0))
            .optional()?;
        Ok(data.map(|text| serde_json::from_str(&text)).transpose()?)
    }

    /// Look up only local candidates, then use the normal card read path.
    /// The caller still verifies identity and ownership before rebinding.
    pub fn rebind_candidates(&self, actor: &Value) -> Result<Vec<Value>> {
        if actor["node_id"] != self.clock.node {
            return Ok(Vec::new());
        }
        self.cards_by_id_query(
            REBIND_IDS,
            params![
                self.clock.node,
                actor["run_id"].as_str(),
                actor["session"].as_str()
            ],
        )
    }

    /// A normal process exit must not cancel an active claim.
    pub fn starting_cards(&self, run_id: &str) -> Result<Vec<Value>> {
        self.cards_by_id_query(STARTING_IDS, [run_id])
    }

    fn cards_by_id_query(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<Value>> {
        let mut stmt = self.db.prepare_cached(sql)?;
        let ids = stmt.query_map(params, |row| row.get::<_, String>(0))?;
        let mut cards = Vec::new();
        for id in ids {
            if let Some(card) = self.get(&id?)? {
                cards.push(card);
            }
        }
        Ok(cards)
    }

    pub fn cards(&self) -> Result<Vec<Value>> {
        query_cards(&self.db, ALL_CARDS, [])
    }

    pub fn hook_candidates(&self, actor: &Value) -> Result<Vec<Value>> {
        query_cards(&self.db, &hook_cards(), destination_args(actor))
    }

    /// Look up aliases even before a claim. For a vote, also include the
    /// standalone PR and discard cards without a holder before decoding.
    pub fn pr_candidates(&self, pr: &str, claimed_only: bool) -> Result<Vec<Value>> {
        query_cards(&self.db, PR_CARDS, params![pr, claimed_only])
    }

    pub fn repo_cards(&self, repo: &str, include_feeds: bool) -> Result<Vec<Value>> {
        query_cards(&self.db, REPO_CARDS, params![repo, include_feeds])
    }

    pub fn issue_refresh_candidates(&self) -> Result<Vec<Value>> {
        query_cards(&self.db, REFRESH_ISSUES, [])
    }

    fn cursors(&self) -> Result<BTreeMap<String, i64>> {
        let mut stmt = self.db.prepare_cached("SELECT node, seq FROM received")?;
        Ok(stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn summary(&self) -> Result<Value> {
        Ok(serde_json::to_value(self.cursors()?)?)
    }

    pub fn delta(&self, summary: &Value) -> Result<Value> {
        let peer: BTreeMap<String, i64> = serde_json::from_value(summary.clone())?;
        let mut stmt = self.db.prepare_cached(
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
                    action: Value::Null,
                };
                let action = row.get_ref(4)?.as_str()?;
                bytes += event.encoded_len(action)? + 1;
                if bytes > MAX_DELTA {
                    break 'nodes;
                }
                // Skip parsing the first action of the next packet. Move each
                // parsed action into the envelope instead of cloning its tree.
                let mut value = serde_json::to_value(event)?;
                value["action"] = serde_json::from_str(action)?;
                events.push(value);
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
            let local_echo = event.stamp.node == next.node;
            let stamp = insert_event(&tx, event, local_echo)?;
            next.observe(&stamp);
            nodes.insert(stamp.node);
        }
        materialize(tx, nodes.iter().map(String::as_str), &mut self.revisions)?;
        self.clock = next;
        Ok(())
    }
}

fn cursor(tx: &Transaction<'_>, node: &str) -> Result<i64> {
    Ok(tx
        .prepare_cached("SELECT seq FROM received WHERE node = ?1")?
        .query_row([node], |row| row.get(0))
        .optional()?
        .unwrap_or(0))
}

fn insert_event(tx: &Transaction<'_>, mut event: Event, local_echo: bool) -> Result<Stamp> {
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
    let encoded = serde_json::to_string(&event.action.take())?;
    ensure!(
        event.encoded_len(&encoded)? <= MAX_EVENT,
        "event exceeds 16 MiB"
    );
    let changed = tx
        .prepare_cached(
            "INSERT INTO events (node, seq, millis, counter, card, action)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(node, seq) DO NOTHING",
        )?
        .execute(params![
            stamp.node,
            event.seq,
            stamp.millis,
            stamp.counter,
            event.card,
            encoded
        ])?;
    if changed == 0 {
        // Replay is normal. Reusing a sequence with different content suggests
        // that an old backup has been restored or a node ID has been copied.
        let same = tx
            .prepare_cached(
                "SELECT millis, counter, card, action FROM events WHERE node = ?1 AND seq = ?2",
            )?
            .query_row(params![stamp.node, event.seq], |row| {
                Ok(row.get::<_, i64>(0)? == stamp.millis
                    && row.get::<_, u32>(1)? == stamp.counter
                    && row.get::<_, String>(2)? == event.card
                    && row.get::<_, String>(3)? == encoded)
            })?;
        ensure!(same, "conflicting sequence for node {}", stamp.node);
    } else {
        ensure!(!local_echo, "peer created an event under our node ID");
    }
    Ok(event.stamp)
}

#[cfg(test)]
mod tests {
    use super::replay::{REPLAYED, plain_sync_update, replay_history};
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
    fn session_rebind_uses_indexes_for_unrelated_cards() -> Result<()> {
        let store = memory("one")?;
        let explain = |query: &str, values: &[&str]| -> Result<Vec<String>> {
            let sql = format!("EXPLAIN QUERY PLAN {query}");
            let mut stmt = store.db.prepare(&sql)?;
            Ok(stmt
                .query_map(rusqlite::params_from_iter(values), |row| row.get(3))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let plan = explain(REBIND_IDS, &["one", "run", "chat"])?;
        // A lookup on node_id alone still scans every holder on the same PC.
        for (index, keys) in [
            ("rebind_holder", 2),
            ("rebind_session", 2),
            ("rebind_creator", 3),
            ("rebind_conflict", 1),
        ] {
            assert!(
                plan.iter().any(|line| line.starts_with("SEARCH cards ")
                    && line.contains(index)
                    && line.matches("=?").count() >= keys),
                "{plan:?}"
            );
        }
        let plan = explain(STARTING_IDS, &["run"])?;
        assert!(
            plan.iter().any(|line| line.starts_with("SEARCH cards ")
                && line.contains("starting_run")
                && line.contains("=?")),
            "{plan:?}"
        );
        Ok(())
    }

    #[test]
    fn rebind_matches_each_role_once_in_card_order() -> Result<()> {
        let store = memory("one")?;
        let actor = json!({"node_id":"one","run_id":"run","session":"chat"});
        let provisional = json!({"node_id":"one","run_id":"run","session":"run"});
        for (id, mut card) in [
            (
                "session",
                json!({"holder":{"node_id":"one","run_id":"old","session":"chat"}}),
            ),
            (
                "run",
                json!({"holder":{"node_id":"one","run_id":"run","session":"other"}}),
            ),
            ("creator", json!({"creator":provisional})),
            (
                "loser",
                json!({"conflict":true,"other_claimants":[provisional]}),
            ),
            (
                "all",
                json!({"holder":actor, "creator":provisional, "conflict":true,
                "other_claimants":[provisional]}),
            ),
            (
                "settled",
                json!({"creator":actor,"conflict":true,"other_claimants":[actor]}),
            ),
            (
                "remote",
                json!({"holder":{"node_id":"two","run_id":"run","session":"chat"}}),
            ),
        ] {
            card["id"] = json!(id);
            store.db.execute(
                "INSERT INTO cards (id, value) VALUES (?1, ?2)",
                params![id, card.to_string()],
            )?;
        }
        let ids = |actor: &Value| -> Result<Vec<String>> {
            Ok(store
                .rebind_candidates(actor)?
                .iter()
                .map(|c| c["id"].as_str().unwrap().to_owned())
                .collect())
        };
        assert_eq!(ids(&actor)?, ["all", "creator", "loser", "run", "session"]);
        assert_eq!(ids(&provisional)?, ["all", "run"]);
        assert!(ids(&json!({"node_id":"two","run_id":"run","session":"chat"}))?.is_empty());
        Ok(())
    }

    #[test]
    fn expiry_only_finds_starting_holders_by_run() -> Result<()> {
        let store = memory("one")?;
        for (id, run, state) in [
            ("live", "run", "active"),
            ("waiting", "run", "waiting"),
            ("another", "other", "starting"),
            ("starting", "run", "starting"),
        ] {
            // Older reservations may only have a run ID.
            let card = json!({"id":id,"holder":{"run_id":run,"state":state}});
            store.db.execute(
                "INSERT INTO cards (id, value) VALUES (?1, ?2)",
                params![id, card.to_string()],
            )?;
        }
        let starting = store.starting_cards("run")?;
        assert_eq!(starting.len(), 1);
        assert_eq!(starting[0]["id"], "starting");
        assert!(store.starting_cards("unknown")?.is_empty());
        Ok(())
    }

    #[test]
    fn hook_candidates_skip_unrelated_issues_and_resolve_pr_conflicts() -> Result<()> {
        let store = memory("one")?;
        let actor = json!({"node":"Desk","node_id":"one","os":"windows","provider":"codex"});
        let sql = format!("EXPLAIN QUERY PLAN {}", hook_cards());
        let mut stmt = store.db.prepare(&sql)?;
        let plan = stmt
            .query_map(destination_args(&actor), |row| row.get::<_, String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert!(
            plan.iter()
                .any(|line| line.starts_with("SEARCH cards")
                    && line.contains("pending_destinations")),
            "{plan:?}"
        );
        assert!(!plan.iter().any(|line| line == "SCAN cards"), "{plan:?}");
        for index in ["rebind_conflict", "held_pr", "feed_selectors"] {
            assert!(plan.iter().any(|line| line.contains(index)), "{plan:?}");
        }
        let insert = |id: &str, mut value: Value| -> Result<()> {
            value["id"] = json!(id);
            store.db.execute(
                "INSERT INTO cards VALUES (?1, ?2)",
                params![id, value.to_string()],
            )?;
            Ok(())
        };
        for i in 0..500 {
            insert(&format!("gh:org/repo#{i}"), json!({"kind":"issue"}))?;
        }
        insert(
            "R1",
            json!({"kind":"request","status":"todo","approved":false}),
        )?;
        insert(
            "R2",
            json!({"kind":"request","status":"doing","approved":true}),
        )?;
        for (id, to) in [
            ("other-pc", json!({"node":"two"})),
            ("other-os", json!({"os":"macos"})),
            ("other-ai", json!({"provider":"claude"})),
        ] {
            insert(
                id,
                json!({"kind":"request","status":"todo","approved":true,"to":to}),
            )?;
        }
        assert!(store.hook_candidates(&actor)?.is_empty());
        insert(
            "R3",
            json!({"kind":"request","status":"todo","approved":true}),
        )?;
        insert(
            "gh:org/repo#501",
            json!({"kind":"issue","repo":"org/repo","pr":502,
            "holder":{"session":"a"}}),
        )?;
        assert_eq!(store.hook_candidates(&actor)?.len(), 1);
        insert(
            "gh:org/repo#502",
            json!({"kind":"pr","holder":{"session":"b"}}),
        )?;
        let cards = store.hook_candidates(&actor)?;
        assert_eq!(cards.len(), 3);
        assert_eq!(cards[0]["id"], "R3");
        assert!(cards[1..].iter().all(|c| c["pr_conflict"] == true));
        for name in ["Desk", "one", "any", ""] {
            insert(
                &format!("target-{name}"),
                json!({"kind":"request","status":"todo","approved":true,"to":{"node":name,"os":"windows","provider":"codex"}}),
            )?;
        }
        assert_eq!(store.hook_candidates(&actor)?.len(), 7);
        Ok(())
    }

    #[test]
    fn pr_candidates_use_indexed_aliases_and_only_decode_relevant_rows() -> Result<()> {
        let store = memory("one")?;
        let pr = "gh:org/repo#7";
        let mut stmt = store
            .db
            .prepare(&format!("EXPLAIN QUERY PLAN {PR_CARDS}"))?;
        let plan = stmt
            .query_map(params![pr, true], |r| r.get::<_, String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert!(
            plan.iter()
                .any(|line| line.contains("SEARCH") && line.contains("pr_alias")),
            "{plan:?}"
        );
        for n in 1..=300 {
            let id = format!("gh:org/issues#{n}");
            let card = json!({"id":id,"kind":"issue","pr_repo":"Org/Repo","pr":n});
            store.db.execute(
                "INSERT INTO cards VALUES (?1, ?2)",
                params![id, card.to_string()],
            )?;
        }
        assert!(store.pr_candidates(pr, true)?.is_empty());
        let cards = store.pr_candidates(pr, false)?;
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["id"], "gh:org/issues#7");
        assert!(store.pr_candidates("gh:other/repo#7", false)?.is_empty());
        Ok(())
    }

    #[test]
    fn repo_cards_resolve_only_matching_ids_and_optional_feeds() -> Result<()> {
        let mut store = memory("one")?;
        let mut stmt = store
            .db
            .prepare(&format!("EXPLAIN QUERY PLAN {REPO_CARDS}"))?;
        let plan = stmt
            .query_map(params!["org/repo", true], |r| r.get::<_, String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert!(
            plan.iter()
                .any(|line| line.contains("SEARCH") && line.contains("card_repo")),
            "{plan:?}"
        );
        drop(stmt);
        store.append(
            "sync:created:one",
            json!({"op":"github","created_feed":"viewer","fields":{"kind":"sync"}}),
        )?;
        for repo in ["Org/Repo", "org/other"] {
            let stamp = store.stamp();
            store.append(&format!("gh:{}#1",repo.to_ascii_lowercase()), json!({
                "op":"claim","base":0,"stamp":stamp,"holder":{"session":repo,"node_id":"one","provider":"codex"},
                "fields":{"kind":"issue","repo":repo,"pr_repo":"org/shared","pr":7}
            }))?;
        }
        store.append_many((2..=300).map(|n| {
            (
                format!("gh:org/other#{n}"),
                json!({"op":"github","fields":{"kind":"issue","repo":"org/other"}}),
            )
        }))?;
        let cards = store.repo_cards("org/REPO", false)?;
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["pr_conflict"], true);
        assert_eq!(store.repo_cards("org/repo", true)?.len(), 2);
        assert!(store.repo_cards("org/empty", false)?.is_empty());
        Ok(())
    }

    #[test]
    fn list_queries_use_indexes_before_reading_cards() -> Result<()> {
        let store = memory("one")?;
        let actor = json!({"node_id":"one","session":"chat","provider":"codex"});
        for (filters, inbox, indexes) in [
            (
                json!({}),
                false,
                &["unfinished_cards", "completed_cards"][..],
            ),
            (json!({"column":"done"}), false, &["completed_cards"]),
            (json!({"mine":true}), false, &["rebind_session"][..]),
            (json!({"column":"todo"}), false, &["card_status"]),
            (json!({"to_me":true}), false, &["card_destination"]),
            (json!({"repo":"org/work"}), false, &["card_repo"]),
            (
                json!({}),
                true,
                &[
                    "rebind_session",
                    "creator_session",
                    "pending_destinations",
                    "approved_handoffs",
                    "rebind_conflict",
                ],
            ),
        ] {
            let (sql, args) = list_query(&actor, &filters, inbox, "2026-01-01T00:00:00", false);
            let plan = store
                .db
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?
                .query_map(rusqlite::params_from_iter(args), |row| {
                    row.get::<_, String>(3)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for index in indexes.iter().chain(["feed_selectors"].iter()) {
                assert!(plan.iter().any(|step| step.contains(index)), "{plan:?}");
            }
            assert!(!plan.iter().any(|step| step == "SCAN cards"), "{plan:?}");
            if indexes.contains(&"completed_cards") {
                assert_eq!(
                    plan.iter()
                        .filter(|step| step.starts_with("SEARCH cards ")
                            && step.contains("completed_cards"))
                        .count(),
                    2,
                    "{plan:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn board_reads_skip_expired_rows_and_keep_uncertain_times() -> Result<()> {
        let store = memory("one")?;
        store.db.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i < 2000)
             INSERT INTO cards SELECT i, json_object('id', i, 'status', 'done',
                 'repo', 'Org/Repo', 'updated_at', '2024-02-29T23:59:59.987654321+00:00')
             FROM n",
        )?;
        let insert = |id: &str, time: Value| -> Result<()> {
            let card = json!({"id":id,"kind":"request","repo":"Org/Repo",
                "status":"done","updated_at":time});
            store.db.execute(
                "INSERT INTO cards VALUES (?, ?)",
                params![id, card.to_string()],
            )?;
            Ok(())
        };
        insert("boundary", json!("2026-01-01T00:00:00Z"))?;
        insert("later", json!("2026-01-01T00:00:00.000000001+00:00"))?;
        insert("offset", json!("2025-12-31T23:00:00-01:00"))?;
        insert("invalid", json!("2023-02-29T00:00:00Z"))?;
        insert("date-only", json!("2024-03-01"))?;
        insert("numeric", json!(123))?;
        insert("clock", json!("now"))?;
        insert("two-z", json!("2024-01-01T00:00:00ZZ"))?;
        insert("two-zones", json!("2024-01-01T00:00:00+00:00Z"))?;
        insert("missing", Value::Null)?;
        store.db.execute_batch(
            "UPDATE cards SET value = json_set(value, '$.status', 'todo') WHERE id = '1';
             UPDATE cards SET value = json_set(value, '$.holder',
                json_object('session','s','node_id','one','provider','codex'))
             WHERE id IN ('1','2','missing','later');
             INSERT INTO cards VALUES ('feed', json_object('id', 'feed', 'kind', 'sync',
                'created_feed', 'user'))",
        )?;
        let actor = json!({"session":"s","node_id":"one","provider":"codex"});
        for (filters, count) in [
            (json!({}), 12),
            (json!({"repo":"org/repo"}), 12),
            (json!({"column":"done"}), 11),
            (json!({"column":"todo"}), 2),
            (json!({"column":"done","repo":"org/repo"}), 11),
            (json!({"mine":true}), 4),
            (json!({"mine":true,"column":"done"}), 3),
        ] {
            let rows = list_candidates(
                &store.db,
                &actor,
                &filters,
                false,
                "2026-01-01T00:00:00Z".parse()?,
                false,
            )?;
            assert_eq!(rows.len(), count, "{filters}");
            assert!(rows.iter().any(|r| r["id"] == "feed"));
        }
        assert!(store.get("2")?.is_some());
        Ok(())
    }

    #[test]
    fn list_candidates_decode_only_matching_cards_and_selectors() -> Result<()> {
        let store = memory("one")?;
        let actor =
            json!({"node_id":"one","node":"Home","os":"macos","session":"s","provider":"codex"});
        let insert = |id: &str, mut card: Value| -> Result<()> {
            card["id"] = json!(id);
            store.db.execute(
                "INSERT INTO cards VALUES (?, ?)",
                params![id, card.to_string()],
            )?;
            Ok(())
        };
        for n in 1..=300 {
            insert(
                &format!("gh:org/archive#{n}"),
                json!({"kind":"issue","status":"done",
                "repo":"org/archive","to":{"node":"Work"},"holder":{"node_id":"one","session":"other"}}),
            )?;
        }
        let ids = |filters: Value, inbox: bool| -> Result<Vec<String>> {
            Ok(
                list_candidates(&store.db, &actor, &filters, inbox, Utc::now(), false)?
                    .iter()
                    .map(|c| c["id"].as_str().unwrap().to_owned())
                    .collect(),
            )
        };
        insert(
            "unrelated",
            json!({"to":{"node":"Work"},"conflict":true,"other_claimants":[{"session":"another"}]}),
        )?;
        insert(
            "no-reply",
            json!({"to":{"node":"Work"},"creator":actor,"thread":[]}),
        )?;
        assert!(ids(json!({}), true)?.is_empty());
        for filter in [
            json!({"mine":true}),
            json!({"to_me":true}),
            json!({"column":"todo"}),
            json!({"repo":"org/work"}),
        ] {
            assert!(ids(filter, false)?.is_empty());
        }
        insert(
            "sync:created:one",
            json!({"kind":"sync","created_feed":"user"}),
        )?;
        insert(
            "a",
            json!({"kind":"issue","status":"review","repo":"Org/Work","pr_repo":"org/shared","pr":1,
            "to":{"node":"one","provider":"any","os":""},"holder":actor}),
        )?;
        insert(
            "b",
            json!({"kind":"pr","holder":{"node_id":"one","session":"s","provider":"other"}}),
        )?;
        insert(
            "gh:org/shared#1",
            json!({"kind":"pr","holder":{"session":"another"}}),
        )?;
        insert(
            "c",
            json!({"kind":"request","approved":true,"status":"todo","to":{"node":"Home"}}),
        )?;
        insert(
            "d",
            json!({"kind":"request","approved":false,"status":"todo","to":{}}),
        )?;
        insert(
            "e",
            json!({"kind":"request","approved":true,"status":"todo","to":{"os":"other"}}),
        )?;
        insert(
            "f",
            json!({"handoff":{"approved":true,"to":{"node":"any","os":"macos","provider":"codex"}}}),
        )?;
        insert(
            "g",
            json!({"handoff":{"approved":false,"to":{"node":"Home"}}}),
        )?;
        insert(
            "h",
            json!({"handoff":{"approved":true,"to":{"provider":"other"}}}),
        )?;
        insert(
            "i",
            json!({"creator":actor,"thread":[{"op":"comment","note":"reply"}]}),
        )?;
        insert("j", json!({"conflict":true,"other_claimants":[actor]}))?;
        insert(
            "k",
            json!({"holder":actor,"thread":[{"op":"comment","note":"reply"}]}),
        )?;
        insert("l", json!({"holder":actor,"conflict":true}))?;
        let filters = json!({"repo":"org/WORK","column":"review","to_me":true,"mine":true});
        assert_eq!(ids(filters.clone(), false)?, ["a", "sync:created:one"]);
        assert_eq!(ids(filters, true)?, ["a", "sync:created:one"]);
        assert_eq!(
            ids(json!({"mine":true}), false)?,
            ["a", "k", "l", "sync:created:one"]
        );
        assert_eq!(
            ids(json!({"column":"todo","to_me":true}), false)?,
            ["c", "d", "sync:created:one"]
        );
        let incoming = list_candidates(&store.db, &actor, &json!({}), true, Utc::now(), false)?;
        assert_eq!(incoming[0]["pr_conflict"], true);
        assert_eq!(
            ids(json!({}), true)?,
            ["a", "c", "f", "i", "j", "k", "l", "sync:created:one"]
        );
        assert_eq!(
            list_candidates(&store.db, &actor, &json!({}), false, Utc::now(), false)?,
            store.cards()?
        );
        Ok(())
    }

    #[test]
    fn list_candidates_follow_replicated_destination_and_holder_changes() -> Result<()> {
        let mut source = memory("source")?;
        let mut local = memory("one")?;
        let id = "gh:org/repo#1";
        let actor = json!({"node_id":"one","session":"chat","provider":"codex"});
        let stamp = source.stamp();
        source.append(
            id,
            json!({"op":"claim","base":0,"stamp":stamp,"holder":actor,
            "fields":{"kind":"issue","to":{"node":"one"}}}),
        )?;
        local.apply(source.delta(&local.summary()?)?)?;
        source.append(id, json!({"op":"patch","fields":{"to":{"node":"two"}}}))?;
        source.append(
            id,
            json!({"op":"rebind","owner":stamp,"holder":{"node_id":"two","session":"chat","provider":"codex"}}),
        )?;
        let batch = source.delta(&local.summary()?)?;
        local.apply(json!([batch[1]]))?;
        let filters = [json!({"mine":true}), json!({"to_me":true})];
        for f in &filters {
            assert_eq!(
                list_candidates(&local.db, &actor, f, false, Utc::now(), false)?.len(),
                1
            );
        }
        local.apply(batch.clone())?;
        local.apply(batch)?;
        for f in &filters {
            assert!(list_candidates(&local.db, &actor, f, false, Utc::now(), false)?.is_empty());
        }
        Ok(())
    }

    #[test]
    fn manual_refresh_keeps_open_and_reopenable_issues_only() -> Result<()> {
        let store = memory("one")?;
        for (id, kind, status, feed) in [
            ("a", "issue", "todo", None),
            ("b", "issue", "doing", Some("other")),
            ("c", "issue", "review", None),
            ("d", "issue", "done", Some("viewer")),
            ("e", "issue", "done", None),
            ("f", "request", "todo", None),
            ("g", "sync", "todo", Some("viewer")),
            ("h", "pr", "review", None),
        ] {
            let card = json!({"id":id, "kind":kind, "status":status, "created_feed":feed});
            store.db.execute(
                "INSERT INTO cards(id,value) VALUES (?,?)",
                params![id, card.to_string()],
            )?;
        }
        let cards = store.issue_refresh_candidates()?;
        let ids: Vec<_> = cards.iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["a", "b", "c", "d"]);
        let plan = store
            .db
            .prepare(&format!("EXPLAIN QUERY PLAN {REFRESH_ISSUES}"))?
            .query_map([], |r| r.get::<_, String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert!(
            plan.iter().any(|step| step.contains("refresh_issue_ids")),
            "{plan:?}"
        );
        Ok(())
    }

    const SYNC: &str = "sync:org/repo";

    fn synced(n: i64) -> Value {
        let at = DateTime::from_timestamp(n * 300, 0).unwrap().to_rfc3339();
        json!({"op":"github","fields":{"kind":"sync","last_sync":at},"at":at})
    }

    #[test]
    fn card_revision_tracks_materialized_rows_across_sync_and_gaps() -> Result<()> {
        let mut source = memory("one")?;
        let mut other = memory("two")?;
        let initial = other.card_revision();
        source.append_many((1..=2).map(|n| (SYNC.to_owned(), synced(n))))?;
        other.apply(source.delta(&other.summary()?)?)?;
        assert_eq!(other.summary()?, json!({"one":2}));
        assert_eq!(other.get(SYNC)?.unwrap()["last_sync"], synced(2)["at"]);
        assert_eq!(other.card_revision(), initial);

        source.append_many([
            (SYNC.to_owned(), synced(3)),
            ("R1".to_owned(), create("Remote")),
        ])?;
        let packet = source.delta(&other.summary()?)?;
        other.apply(json!([packet[1]]))?;
        assert_eq!(other.card_revision(), initial);
        assert!(other.get("R1")?.is_none());
        // Only a timestamp arrives, but it also exposes the pending request.
        other.apply(json!([packet[0]]))?;
        assert_ne!(other.card_revision(), initial);
        let revision = other.card_revision();
        assert_eq!(other.cards()?, source.cards()?);
        other.apply(packet)?;
        assert_eq!(other.card_revision(), revision);
        other.append_many([
            ("R1".to_owned(), patch("Local")),
            (SYNC.to_owned(), synced(4)),
        ])?;
        assert_ne!(other.card_revision(), revision);
        Ok(())
    }

    #[test]
    fn only_plain_repository_sync_rows_can_skip_invalidation() -> Result<()> {
        let mut plain = memory("one")?;
        plain.append(SYNC, synced(0))?;
        for field in ["holder", "pr", "pr_repo"] {
            let mut linked = plain.get(SYNC)?.unwrap();
            linked[field] = json!(1);
            assert!(!plain_sync_update(&plain.db, SYNC, Some(&linked))?);
        }
        let mut feed = synced(0);
        feed["created_feed"] = json!("alice");
        let mut attached = synced(0);
        attached["fields"]["attachments"] = json!([{"hash":"file","size":4}]);
        for action in [create("Visible"), feed, attached] {
            let mut store = memory("one")?;
            let initial = store.card_revision();
            store.append(SYNC, action)?;
            assert_ne!(store.card_revision(), initial);
            let revision = store.card_revision();
            let mut plain = synced(1);
            plain["fields"]["attachments"] = json!([]);
            store.append(SYNC, plain)?;
            assert_ne!(store.card_revision(), revision);
            let revision = store.card_revision();
            store.append(SYNC, synced(2))?;
            assert_eq!(store.card_revision(), revision);
        }
        Ok(())
    }

    #[test]
    fn failed_materialization_does_not_advance_revisions_or_cursors() -> Result<()> {
        let mut store = memory("one")?;
        let initial = store.card_revision();
        let files = store.attachment_revision();
        store.db.execute_batch(
            "CREATE TEMP TRIGGER reject_card BEFORE INSERT ON cards
             WHEN NEW.id = 'R2'
             BEGIN SELECT RAISE(ABORT, 'reject card'); END;",
        )?;
        let mut first = create("With file");
        first["fields"]["attachments"] = json!([{"hash":"file","size":4}]);
        let batch = [
            ("R1".to_owned(), first),
            ("R2".to_owned(), create("Rejected")),
        ];
        assert!(store.append_many(batch).is_err());
        assert_eq!(store.card_revision(), initial);
        assert_eq!(store.attachment_revision(), files);
        assert_eq!(store.summary()?, json!({}));
        assert!(store.cards()?.is_empty());

        // Reuse the same statements after the aborted batch, with new bindings.
        store.append("R3", create("Retry"))?;
        assert_eq!(store.summary()?, json!({"one":1}));
        assert_eq!(store.get("R3")?.unwrap()["title"], "Retry");
        assert!(store.get("R1")?.is_none());
        assert!(store.get("R2")?.is_none());
        Ok(())
    }

    #[test]
    #[ignore = "manual release-mode measurement"]
    fn measure_card_writes() -> Result<()> {
        use std::time::Instant;

        let mut store = memory("local")?;
        let id = |n| format!("gh:org/repo#{n}");
        let comment = || json!({"op":"comment","note":"Progress","at":"2026-12-02T00:00:00Z"});
        store.append_many((1..=784).flat_map(|n| {
            let create = json!({"op":"create","fields":{"kind":"issue","title":"Work",
                "repo":"org/repo","number":n,"approved":true,"status":"todo"}});
            std::iter::once((id(n), create)).chain((0..8).map(move |_| (id(n), comment())))
        }))?;
        let single = id(101);
        let mut batches = Vec::new();
        let mut appends = Vec::new();
        let mut reads = Vec::new();
        for i in 0..12 {
            let batch: Vec<_> = (1..=100).map(|n| (id(n), comment())).collect();
            let action = comment();
            let start = Instant::now();
            store.append_many(batch)?;
            let batch_time = start.elapsed();
            let start = Instant::now();
            store.append(&single, action)?;
            let append_time = start.elapsed();
            let start = Instant::now();
            let card = store.get(&single)?.unwrap();
            let read_time = start.elapsed();
            assert_eq!(card["thread"].as_array().unwrap().len(), 9 + i);
            if i > 0 {
                batches.push(batch_time);
                appends.push(append_time);
                reads.push(read_time);
            }
        }
        for (name, mut times) in [
            ("append_many(100)", batches),
            ("append", appends),
            ("get", reads),
        ] {
            times.sort_unstable();
            eprintln!("{name} median: {:?}", times[times.len() / 2]);
        }
        Ok(())
    }

    #[test]
    fn filling_a_gap_invalidates_removed_attachments_only_once() -> Result<()> {
        let mut source = memory("one")?;
        let mut dest = memory("two")?;
        let mut first = create("With file");
        first["fields"]["attachments"] = json!([{"hash":"file","size":4}]);
        source.append("R1", first)?;
        source.append(SYNC, synced(1))?;
        source.append("R1", json!({"op":"patch","fields":{"attachments":[]}}))?;
        let all = source.delta(&json!({}))?;

        dest.apply(json!([all[0]]))?;
        let revision = dest.attachment_revision();
        dest.apply(json!([all[2]]))?;
        assert_eq!(dest.attachment_revision(), revision);
        assert_eq!(dest.attachment_candidates()?.len(), 1);
        dest.apply(json!([all[1]]))?;
        assert_eq!(dest.attachment_revision(), revision + 1);
        assert!(dest.attachment_candidates()?.is_empty());
        dest.apply(all)?;
        assert_eq!(dest.attachment_revision(), revision + 1);
        assert_eq!(dest.cards()?, source.cards()?);
        Ok(())
    }

    #[test]
    fn batch_checks_tail_order_for_each_card_independently() -> Result<()> {
        let mut store = memory("local")?;
        store.append_many([
            ("R1".into(), create("A")),
            ("R2".into(), create("B")),
            (SYNC.into(), synced(1)),
        ])?;
        REPLAYED.set(0);
        store.append_many([
            ("R1".into(), patch("C")),
            ("R2".into(), patch("D")),
            (SYNC.into(), synced(2)),
        ])?;
        assert_eq!(REPLAYED.get(), 3);

        // A delayed edit on R1 must not invalidate R2's ordered tail.
        let packet = json!([
            {"stamp":{"node":"peer","millis":1,"counter":0},"seq":1,"card":"R1","action":patch("Late")},
            {"stamp":{"node":"peer","millis":4102444800000_i64,"counter":0},"seq":2,"card":"R2","action":patch("New")}
        ]);
        REPLAYED.set(0);
        store.apply(packet.clone())?;
        assert_eq!(REPLAYED.get(), 4);
        REPLAYED.set(0);
        store.apply(packet)?;
        assert_eq!(REPLAYED.get(), 0);
        for id in ["R1", "R2", SYNC] {
            assert_eq!(store.get(id)?, replay_history(&store.db, id)?);
        }
        Ok(())
    }

    #[test]
    fn consecutive_sync_markers_only_replay_the_new_suffix() -> Result<()> {
        let mut store = memory("one")?;
        store.append_many((1..=8640).map(|n| (SYNC.to_owned(), synced(n))))?;
        REPLAYED.set(0);
        store.append_many([(SYNC.into(), synced(8641)), (SYNC.into(), synced(8642))])?;
        assert_eq!(REPLAYED.get(), 2);
        assert_eq!(store.get(SYNC)?, replay_history(&store.db, SYNC)?);
        Ok(())
    }

    #[test]
    fn ordered_comments_replay_one_event_even_with_long_threads() -> Result<()> {
        let mut store = memory("one")?;
        let comment = |i| json!({"op":"comment","note":format!("Message {i}")});
        store.append("R1", create("Title"))?;
        let mut start = 1;
        for len in [10, 100, 1_000] {
            store.append_many((start..len).map(|i| ("R1".into(), comment(i))))?;
            REPLAYED.set(0);
            store.append("R1", comment(len))?;
            assert_eq!(REPLAYED.get(), 1);
            let card = store.get("R1")?.unwrap();
            assert_eq!(card["thread"].as_array().unwrap().len(), len);
            // Serialization and storage still span the entire resulting card.
            let bytes: i64 = store.db.query_row(
                "SELECT length(CAST(value AS BLOB)) FROM cards WHERE id = 'R1'",
                [],
                |row| row.get(0),
            )?;
            eprintln!("prior events={len}, replayed=1, stored JSON={bytes} bytes");
            assert_eq!(Some(card), replay_history(&store.db, "R1")?);
            start = len + 1;
        }
        Ok(())
    }

    #[test]
    fn ordinary_tails_fall_back_on_reordering_batches_and_invalid_cache() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("board.sqlite");
        let event = |seq: i64, millis: i64, action: Value| {
            json!({"stamp":{"node":"peer","millis":millis,"counter":0},
                "seq":seq,"card":"R1","action":action})
        };
        let check = |store: &mut Store, packet: Value, count: usize| -> Result<()> {
            REPLAYED.set(0);
            store.apply(packet)?;
            assert_eq!(REPLAYED.get(), count);
            assert_eq!(store.get("R1")?, replay_history(&store.db, "R1")?);
            Ok(())
        };
        let mut store = Store::open(&path, "local")?;
        check(&mut store, json!([event(1, 10, create("A"))]), 1)?;
        drop(store);
        let mut store = Store::open(&path, "local")?;
        let second = event(2, 30, patch("B"));
        check(&mut store, json!([second]), 1)?;
        assert_eq!(store.get("R1")?.unwrap()["approved"], false);
        check(&mut store, json!([second]), 0)?;
        check(&mut store, json!([event(3, 20, patch("Earlier"))]), 3)?;
        assert_eq!(store.get("R1")?.unwrap()["title"], "B");
        check(&mut store, json!([event(5, 50, patch("D"))]), 0)?;
        check(&mut store, json!([event(4, 40, patch("C"))]), 5)?;
        check(
            &mut store,
            json!([event(6, 60, patch("E")), event(7, 70, patch("F"))]),
            7,
        )?;
        store.db.execute(
            "UPDATE cards SET value = json_set(value,'$.approval_hash','stale') WHERE id = 'R1'",
            [],
        )?;
        check(&mut store, json!([event(8, 80, patch("G"))]), 8)?;
        store.db.execute("DELETE FROM cards WHERE id = 'R1'", [])?;
        check(&mut store, json!([event(9, 90, patch("H"))]), 9)?;
        Ok(())
    }

    #[test]
    fn handoff_approval_and_competing_claim_tails_match_full_replay() -> Result<()> {
        let mut store = memory("local")?;
        let id = "gh:org/repo#1";
        let append = |store: &mut Store, action: Value| -> Result<Value> {
            REPLAYED.set(0);
            store.append(id, action)?;
            assert_eq!(REPLAYED.get(), 1);
            let current = store.get(id)?;
            assert_eq!(current, replay_history(&store.db, id)?);
            Ok(current.unwrap())
        };
        let owner = store.stamp();
        append(
            &mut store,
            json!({"op":"claim","base":0,"stamp":owner,
            "holder":{"session":"sender"},"fields":{"kind":"issue"}}),
        )?;
        let offer = append(
            &mut store,
            json!({"op":"handoff","base":1,"owner":owner,
            "handoff":{"approved":false,"to":{},"note":"Ready"}}),
        )?;
        let approve = |card: &Value| json!({"op":"approve","approval_hash":card["approval_hash"]});
        let approved = append(&mut store, approve(&offer))?;
        assert_eq!(approved["handoff"]["approved"], true);
        let changed = append(&mut store, patch("Updated"))?;
        assert_eq!(changed["handoff"]["approved"], false);
        append(&mut store, approve(&changed))?;
        for session in ["first", "second"] {
            let stamp = store.stamp();
            let current = append(
                &mut store,
                json!({
                    "op":"claim","base":1,"stamp":stamp,"owner":owner,"holder":{"session":session},
                    "replace":true,"handoff":true,"approval_hash":changed["approval_hash"]
                }),
            )?;
            assert_eq!(current["holder"]["session"], "first");
            assert_eq!(current["conflict"], session == "second");
            assert_eq!(current["thread"].as_array().unwrap().len(), 1);
        }
        Ok(())
    }

    #[test]
    fn sync_append_replays_one_action_regardless_of_history_length() -> Result<()> {
        let mut store = memory("one")?;
        let mut counts = Vec::new();
        let mut start = 1;
        for len in [1, 288, 2016, 8640] {
            store.append_many((start..=len).map(|n| (SYNC.to_owned(), synced(n))))?;
            REPLAYED.set(0);
            store.append(SYNC, synced(len + 1))?;
            counts.push(REPLAYED.get());
            assert_eq!(
                store.get(SYNC)?.unwrap()["last_sync"],
                synced(len + 1)["at"]
            );
            assert_eq!(store.summary()?, json!({"one":len+1}));
            start = len + 2;
        }
        assert_eq!(counts, [1; 4]);
        Ok(())
    }

    #[test]
    fn sync_updates_match_full_replay_across_restart_and_gaps() -> Result<()> {
        let event = |node: &str, seq: i64, millis: i64, time: i64| {
            json!({"stamp":{"node":node,"millis":millis,"counter":0},
                "seq":seq,"card":SYNC,"action":synced(time)})
        };
        let a1 = event("a", 1, 10, 1);
        let a2 = event("a", 2, 20, 2);
        let a3 = event("a", 3, 30, 3);
        let b1 = event("b", 1, 30, 4);
        let b2 = event("b", 2, 30, 5);
        let check = |store: &mut Store, packet: Value, count: usize, time: i64| -> Result<()> {
            REPLAYED.set(0);
            store.apply(packet)?;
            assert_eq!(REPLAYED.get(), count);
            let current = store.get(SYNC)?;
            assert_eq!(current, replay_history(&store.db, SYNC)?);
            assert_eq!(current.unwrap()["last_sync"], synced(time)["at"]);
            Ok(())
        };
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state.sqlite");
        {
            let mut store = Store::open(&path, "local")?;
            check(&mut store, json!([a3, b1]), 1, 4)?;
            assert_eq!(store.summary()?, json!({"b":1}));
        }
        let mut store = Store::open(&path, "local")?;
        // When clocks tie, sequence orders events from b and node ID orders a before b.
        check(&mut store, json!([b2]), 1, 5)?;
        check(&mut store, json!([a1, a1]), 3, 5)?;
        check(&mut store, json!([a2]), 5, 5)?;
        check(&mut store, json!([b2, a3]), 0, 5)?;
        assert_eq!(store.summary()?, json!({"a":3,"b":2}));
        assert_eq!(store.delta(&json!({}))?, json!([a1, a2, a3, b1, b2]));
        check(
            &mut store,
            json!([event("b", 3, 50, 7), event("a", 4, 40, 6)]),
            7,
            7,
        )?;
        check(&mut store, json!([event("a", 5, 60, 8)]), 1, 8)?;
        // Adjacent sequence numbers alone do not guarantee clock order.
        check(
            &mut store,
            json!([event("a", 6, 80, 10), event("a", 7, 70, 9)]),
            10,
            10,
        )?;
        Ok(())
    }

    #[test]
    fn sync_replays_history_for_extra_fields_or_missing_cache() -> Result<()> {
        let mut store = memory("one")?;
        store.append(SYNC, synced(1))?;
        let mut update = synced(2);
        update["fields"]["title"] = json!("Metadata");
        REPLAYED.set(0);
        store.append(SYNC, update)?;
        assert_eq!(REPLAYED.get(), 2);
        store
            .db
            .execute("DELETE FROM cards WHERE id = ?1", [SYNC])?;
        REPLAYED.set(0);
        store.append(SYNC, synced(3))?;
        assert_eq!(REPLAYED.get(), 3);
        assert_eq!(store.get(SYNC)?.unwrap()["title"], "Metadata");
        assert_eq!(store.get(SYNC)?, replay_history(&store.db, SYNC)?);
        Ok(())
    }

    #[test]
    fn late_closure_time_patch_cannot_overwrite_a_newer_close_on_replay() -> Result<()> {
        let mut source = memory("one")?;
        let mut peer = memory("two")?;
        let id = "gh:org/repo#3";
        let first = "2026-12-25T10:32:53Z";
        let second = "2026-12-26T10:32:53Z";
        let patch = json!({"op":"patch","fill_closed_at":true,"base":0,"at":first,
            "fields":{"closed_at": first}});
        source.append(
            id,
            json!({"op":"github","at":first,"fields":{"kind":"issue","status":"done"}}),
        )?;
        source.append(id, patch.clone())?;
        assert_eq!(source.get(id)?.unwrap()["closed_at"], first);
        source.append(
            id,
            json!({"op":"github","at":second,"fields":{"status":"todo"}}),
        )?;
        source.append(id, patch.clone())?;
        let open = source.get(id)?.unwrap();
        assert_eq!(open["updated_at"], second);
        assert!(open["closed_at"].is_null());
        source.append(
            id,
            json!({"op":"github","at":second,"fields":{"status":"done","closed_at":second}}),
        )?;
        source.append(id, patch)?;
        let events = source.delta(&json!({}))?;
        peer.apply(json!([events[5], events[1], events[0]]))?;
        peer.apply(json!([events[4], events[3], events[2]]))?;
        peer.apply(events)?;
        assert_eq!(peer.get(id)?, source.get(id)?);
        let card = peer.get(id)?.unwrap();
        assert_eq!(card["updated_at"], second);
        assert_eq!(card["closed_at"], second);
        Ok(())
    }

    #[test]
    fn reordered_closure_and_reopening_keep_the_same_github_time_on_replay() -> Result<()> {
        let mut source = memory("one")?;
        let mut peer = memory("two")?;
        let id = "gh:org/repo#3";
        source.append(
            id,
            json!({"op":"github","fields":{"kind":"issue",
            "status":"done","closed_at":"2026-12-25T10:32:53Z"}}),
        )?;
        source.append(id, json!({"op":"github","fields":{"status":"todo"}}))?;
        source.append(
            id,
            json!({"op":"github","fields":{"status":"done",
            "closed_at":"2026-12-26T01:20:00Z"}}),
        )?;
        source.append(
            id,
            json!({"op":"comment","note":"Follow-up","at":"2026-12-27T11:00:00Z"}),
        )?;
        let events = source.delta(&json!({}))?;
        peer.apply(json!([events[2], events[0]]))?;
        peer.apply(json!([events[3], events[1]]))?;
        peer.apply(events)?;
        assert_eq!(peer.get(id)?, source.get(id)?);
        let card = peer.get(id)?.unwrap();
        assert_eq!(card["closed_at"], "2026-12-26T01:20:00Z");
        assert_eq!(card["updated_at"], "2026-12-27T11:00:00Z");
        Ok(())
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
        REPLAYED.set(0);
        dest.apply(json!([all[1]]))?;
        // R1 extends its cached state and R2 is created by the buffered event.
        assert_eq!(REPLAYED.get(), 2);
        assert_eq!(dest.cards()?, source.cards()?);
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
    fn startup_queries_use_clock_and_holder_indexes() -> Result<()> {
        let store = memory("one")?;
        let explain = |sql: &str, args: &[&str]| -> Result<Vec<String>> {
            let mut stmt = store.db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
            Ok(stmt
                .query_map(rusqlite::params_from_iter(args), |row| row.get(3))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let clock = explain(LATEST_STAMP, &[])?;
        assert!(
            clock.iter().any(|line| line.contains("event_clock")),
            "{clock:?}"
        );
        assert!(
            !clock.iter().any(|line| line.contains("TEMP B-TREE")),
            "{clock:?}"
        );
        let holders = explain(RESTORE_HOLDERS, &["one"])?;
        assert!(
            holders
                .iter()
                .any(|line| line.starts_with("SEARCH cards ") && line.contains("rebind_holder")),
            "{holders:?}"
        );
        assert!(
            holders
                .iter()
                .any(|line| line.starts_with("SEARCH ended_runs ")
                    && line.contains("node=? AND run_id=?")),
            "{holders:?}"
        );
        Ok(())
    }

    #[test]
    fn clock_includes_events_beyond_a_gap_when_upgrading() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state.sqlite");
        let millis = Utc::now().timestamp_millis() + 86_400_000;
        {
            let mut store = Store::open(&path, "local")?;
            // Simulate a database created before the clock index was added.
            store.db.execute_batch("DROP INDEX event_clock")?;
            let event = |seq: i64, time: i64, counter: u32| {
                json!({"stamp":{"node":"peer","millis":time,"counter":counter},
                    "seq":seq,"card":"R1","action":create("Hello")})
            };
            store.apply(json!([
                event(3, millis, 8),
                event(1, millis, 2),
                event(4, millis - 1, 999)
            ]))?;
            assert_eq!(store.summary()?, json!({"peer":1}));
        }
        let mut store = Store::open(&path, "local")?;
        let stamp = store.stamp();
        assert_eq!((stamp.millis, stamp.counter), (millis, 9));
        assert_eq!(store.summary()?, json!({"peer":1}));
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
        REPLAYED.set(0);
        a.append(second, json!({"op":"comment","note":"Still working"}))?;
        assert_eq!(REPLAYED.get(), 1);
        assert_eq!(a.get(second)?.unwrap()["pr_conflict"], true);

        c.apply(base)?;
        claim(&mut c, first, "org/repo")?;
        a.apply(c.delta(&a.summary()?)?)?;
        b.append(third, json!({"op":"patch","fields":{"pr":35}}))?;
        a.apply(b.delta(&a.summary()?)?)?;
        let card = a.get(first)?.unwrap();
        assert_eq!(card["conflict"], true);
        assert_eq!(card["other_claimants"].as_array().unwrap().len(), 1);
        assert_eq!(a.get(second)?.unwrap()["conflict"], false);
        assert_eq!(a.get(second)?, replay_history(&a.db, second)?);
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
    fn replication_counts_escaped_bytes_and_preserves_the_wire_format() -> Result<()> {
        let mut event = Event {
            stamp: Stamp {
                node: "node\"\\\t".into(),
                millis: -1,
                counter: u32::MAX,
            },
            seq: 1,
            card: "R\n🪶".into(),
            action: create("\"\\\n\u{0000}日本語"),
        };
        let bytes = serde_json::to_vec(&event)?;
        let encoded = serde_json::to_string(&event.action.take())?;
        assert_eq!(event.encoded_len(&encoded)?, bytes.len());

        let original: Value = serde_json::from_slice(&bytes)?;
        let mut store = memory("local")?;
        store.apply(json!([original, original]))?;
        assert_eq!(store.delta(&json!({}))?, json!([original]));
        assert_eq!(store.summary()?, json!({"node\"\\\t":1}));
        Ok(())
    }

    #[test]
    #[ignore = "allocates full-size replication packets"]
    fn replication_limits_allow_exact_events_and_resume_without_partial_writes() -> Result<()> {
        let event = |seq: i64, bytes: usize| {
            let mut value = json!({"stamp":{"node":"source","millis":seq,"counter":0},
                "seq":seq,"card":format!("R{seq}"),"action":create("🪶\n")});
            value["action"]["padding"] = json!("");
            let header = serde_json::to_vec(&value).unwrap().len();
            value["action"]["padding"] = Value::String("x".repeat(bytes - header));
            value
        };
        let mut source = memory("local")?;
        let before = source.clock.clone();
        let invalid = Value::Array(vec![event(1, 256), event(2, MAX_EVENT + 1)]);
        assert!(
            source
                .apply(invalid)
                .unwrap_err()
                .to_string()
                .contains("16 MiB")
        );
        assert_eq!(source.clock, before);
        assert_eq!(source.summary()?, json!({}));
        assert!(source.cards()?.is_empty());

        // The existing sender reserves both brackets and a separator per event.
        source.apply(Value::Array(vec![
            event(1, MAX_EVENT),
            event(2, MAX_DELTA - MAX_EVENT - 4),
        ]))?;
        source.apply(Value::Array(vec![event(3, 256)]))?;
        let packet = source.delta(&json!({}))?;
        assert_eq!(serde_json::to_vec(&packet)?.len(), MAX_DELTA - 1);
        let mut dest = memory("peer")?;
        dest.apply(packet)?;
        assert_eq!(dest.summary()?, json!({"source":2}));
        dest.apply(source.delta(&dest.summary()?)?)?;
        assert_eq!(dest.cards()?, source.cards()?);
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
