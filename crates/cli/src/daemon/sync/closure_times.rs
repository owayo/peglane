use super::*;

impl App {
    // A release from any peer may lack GitHub's closedAt. Poll one batch per
    // background pass, newest first. Manual refresh bypasses the retry delay.
    pub(in crate::daemon) fn backfill_closure_times(
        &self,
        mut deferred: Option<&mut ClosureRetries>,
        mut lookup: impl FnMut(&str, &[u64]) -> Result<Vec<Value>>,
    ) -> Result<()> {
        let since = Utc::now() - DONE_RETENTION;
        let now = Instant::now();
        let (revision, reader) = {
            let state = self.shared.lock();
            let revision = state.store.card_revision();
            if let Some((previous, cutoff, retry)) = deferred.as_ref().and_then(|d| d.idle)
                && revision == previous
                && since >= cutoff
                && retry.is_none_or(|until| now < until)
            {
                return Ok(());
            }
            (revision, state.store.board_snapshot()?)
        };
        let cards = reader.missing_closure_times(since)?;
        if let Some(retries) = &mut deferred {
            retries.idle = None;
            retries.waiting.retain(|_, until| *until > now);
        }
        let mut groups = BTreeMap::<&str, BTreeMap<u64, &Value>>::new();
        for card in &cards {
            let (Some(id), Some(repo), Some(n)) = (
                card["id"].as_str(),
                card["repo"].as_str(),
                card["number"].as_u64(),
            ) else {
                continue;
            };
            if !(1..=i32::MAX as u64).contains(&n)
                || id != format!("gh:{repo}#{n}")
                || deferred
                    .as_ref()
                    .is_some_and(|d| d.waiting.contains_key(id))
            {
                continue;
            }
            if deferred.is_some() && !groups.is_empty() && !groups.contains_key(repo) {
                continue;
            }
            let group = groups.entry(repo).or_default();
            group.insert(n, card);
            if deferred.is_some() && group.len() == github::LOOKUP_BATCH {
                break;
            }
        }
        if groups.is_empty()
            && let Some(retries) = &mut deferred
        {
            retries.idle = Some((revision, since, retries.waiting.values().copied().min()));
        }
        for (repo, group) in groups {
            let numbers = group.keys().copied().collect::<Vec<_>>();
            for chunk in numbers.chunks(github::LOOKUP_BATCH) {
                let mut pending = chunk.iter().map(|&n| (n, group[&n])).collect();
                let retry_after = match lookup(repo, chunk) {
                    Ok(rows) => {
                        self.apply_closure_times(repo, &mut pending, rows)?;
                        Duration::ZERO
                    }
                    Err(e) => e
                        .downcast_ref::<github::HttpFailure>()
                        .map_or(Duration::ZERO, |e| e.retry_after),
                };
                if let Some(retries) = &mut deferred {
                    let until = Instant::now() + retry_after.max(Duration::from_secs(1800));
                    for n in pending.keys() {
                        retries.waiting.insert(format!("gh:{repo}#{n}"), until);
                    }
                }
            }
        }
        Ok(())
    }

    fn apply_closure_times(
        &self,
        repo: &str,
        pending: &mut HashMap<u64, &Value>,
        rows: Vec<Value>,
    ) -> Result<()> {
        let mut batch = Vec::new();
        let mut s = self.shared.lock();
        for row in rows {
            if row["repo"] != repo || row["kind"] != "issue" || row["state"] != "closed" {
                continue;
            }
            let (Some(n), Some(at)) = (row["number"].as_u64(), github::closed_at(&row)) else {
                continue;
            };
            let Some(old) = pending.remove(&n) else {
                continue;
            };
            let id = format!("gh:{repo}#{n}");
            let Some(card) = s.store.get(&id)? else {
                continue;
            };
            if card["kind"] != "issue"
                || card["status"] != "done"
                || !card["closed_at"].is_null()
                || card["generation"] != old["generation"]
                || card["updated_at"] != old["updated_at"]
            {
                continue;
            }
            // Ordinary patch shape lets existing peers display the time
            // without losing the Created feed or extending retention.
            batch.push((
                id,
                json!({
                    "op":"patch","fill_closed_at":true,"fields":{"closed_at":at},
                    "base":old["generation"],"at":old["updated_at"]
                }),
            ));
        }
        if !batch.is_empty() {
            s.store.append_many(batch)?;
            drop(s);
            self.net().notify();
        }
        Ok(())
    }
}
