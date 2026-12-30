//! Read the ordinary part of a board page from indexes. Callers still apply
//! the full visibility rules to every candidate, including the exceptional rows.
use super::*;

pub struct PageCandidates {
    pub cards: Vec<Value>,
    pub omitted: BTreeMap<String, u64>,
}

impl BoardSnapshot {
    /// Count rows omitted from this read. The caller adds visible candidates
    /// to the same totals before applying its cursor and output limit.
    pub fn page_candidates(
        self,
        since: DateTime<Utc>,
        after: &str,
        limit: usize,
    ) -> Result<PageCandidates> {
        let db = &self.0;
        create_card_views(db)?;
        let mut counts = BTreeMap::new();
        let mut ids: Vec<String> = Vec::new();

        // Keep one extra row to detect a next page. An unapproved request
        // or Created issue may be invisible, so it never consumes this budget.
        let mut active = db.prepare(
            "SELECT id, json_extract(value, '$.status'),
                    json_type(value, '$.approved') IS 'true'
                    AND json_extract(value, '$.created_feed') IS NULL
             FROM cards INDEXED BY unfinished_cards
             WHERE json_extract(value, '$.status') IS NOT 'done'
               AND json_extract(value, '$.kind') IS NOT 'sync'
             ORDER BY id",
        )?;
        let mut rows = active.query([])?;
        let mut selected = 0;
        while let Some(row) = rows.next()? {
            let id = row.get_ref(0)?.as_str()?;
            if !row.get::<_, bool>(2)? {
                ids.push(id.to_owned());
            } else if id > after && selected <= limit {
                selected += 1;
                ids.push(id.to_owned());
            } else if let Ok(status) = row.get_ref(1)?.as_str() {
                *counts.entry(status.to_owned()).or_default() += 1;
            }
        }

        // Count approved completions from the time index. In the cutoff
        // second or for nonstandard dates, use chrono's exact comparison.
        let cutoff = since.format("%Y-%m-%dT%H:%M:%S").to_string();
        let range = |condition: &str| {
            format!(
                "SELECT id, json_type(value, '$.approved') IS 'true' AS approved,
                    json_extract(value, '$.updated_at') AS updated
             FROM cards INDEXED BY completed_cards
             WHERE json_extract(value, '$.status') = 'done'
               AND json_extract(value, '$.kind') IS NOT 'sync'
               AND {DONE_TIME} {condition}"
            )
        };
        let mut done = db.prepare(&format!(
            "SELECT count(*) FROM ({}) WHERE approved",
            range("> ?1")
        ))?;
        let mut total: i64 = done.query_row([&cutoff], |row| row.get(0))?;
        let mut special = db.prepare(&format!(
            "SELECT * FROM ({}) WHERE NOT approved UNION ALL {} UNION ALL {}",
            range("> ?1"),
            range("= ?1"),
            range("IS NULL")
        ))?;
        let mut rows = special.query([cutoff])?;
        while let Some(row) = rows.next()? {
            if row
                .get_ref(2)?
                .as_str()
                .ok()
                .and_then(|s| s.parse::<DateTime<Utc>>().ok())
                .is_some_and(|time| time < since)
            {
                continue;
            }
            if row.get::<_, bool>(1)? {
                total += 1;
            } else {
                ids.push(row.get(0)?);
            }
        }
        counts.insert("done".into(), total as u64);

        // One binding regardless of the number of exceptions. The PR view
        // still sees aliases and holders outside this page.
        let cards = query_cards(
            db,
            "SELECT value FROM current_cards WHERE id IN (
                SELECT value FROM json_each(?1)
                UNION ALL SELECT id FROM cards WHERE json_extract(value, '$.kind') = 'sync'
                  AND json_extract(value, '$.created_feed') IS NOT NULL
             ) ORDER BY id",
            [serde_json::to_string(&ids)?],
        )?;
        Ok(PageCandidates {
            cards,
            omitted: counts,
        })
    }
}
