//! An agent polls by PR ID. Only the local participant writes its own messages,
//! reports and final release. Receiving a peer event never runs an operation.
use super::*;
use peglane_core::coordination::{Report, claim, decide, fingerprint, linked_pr, party};

fn review(reason: &str) -> Value {
    json!({"ok":true,"result":"needs_review","reason":reason})
}

impl App {
    pub(super) fn coordinate(&self, p: &Value, actor: &Value) -> Result<Value> {
        let pr = canonical(p["card"].as_str().context("Missing PR")?)?;
        let (repo, number) = pr
            .strip_prefix("gh:")
            .and_then(|id| id.split_once('#'))
            .context("Expected owner/repo#PR")?;
        // Check participation before using the connected account. Never hold
        // shared state over a network call. Re-read every owner afterwards.
        self.shared.lock().participants(&pr, actor)?;
        let target = self
            .github
            .with_client(|client| client.coordination_target(repo, number.parse()?));
        // An unverified PR still has a local discussion. Never use its messages
        // as reports or release claims until GitHub supplies a complete target.
        let (head, issues) = target.unwrap_or_default();
        let peers = self.net().peers();
        let result = self
            .shared
            .lock()
            .coordinate(&pr, &head, &issues, p, actor, &peers)?;
        if result["changed"] == true {
            self.net().notify();
        }
        Ok(result)
    }
}

impl State {
    fn participants(&self, pr: &str, actor: &Value) -> Result<Vec<Value>> {
        let mut cards = self.store.pr_candidates(pr, false)?;
        if let Some(card) = self.store.get(pr)?
            && card["kind"] == "pr"
            && (card["holder"].is_object() || card["yielded"].is_object())
        {
            cards.push(card);
        }
        ensure!(cards.iter().any(|c| same(&c["holder"],actor)
            || same(&c["yielded"]["claim"]["holder"],actor)), "Only participants can coordinate");
        Ok(cards)
    }

    fn present(&self, holder: &Value, peers: &[Peer]) -> bool {
        let Some(node) = holder["node_id"].as_str() else {
            return false;
        };
        let active = |live: &Value| {
            same(live, holder)
                && live["run_id"] == holder["run_id"]
                && matches!(live["state"].as_str(), Some("active" | "waiting"))
        };
        if self.settings["node_id"] == node {
            self.sessions.list().iter().any(active)
        } else {
            peers.iter().any(|p| p.node_id == node && p.online)
                && self
                    .remote
                    .get(node)
                    .is_some_and(|sessions| sessions.iter().any(active))
        }
    }

    pub(super) fn coordinate(
        &mut self,
        pr: &str,
        head: &str,
        issues: &[u64],
        p: &Value,
        actor: &Value,
        peers: &[Peer],
    ) -> Result<Value> {
        let cards = self.participants(pr, actor)?;
        let repo = pr.split_once('#').context("Missing PR")?.0;
        let mut linked = vec![];
        let mut claims = vec![];
        let mut parties = vec![];
        let mut released = vec![];
        for c in &cards {
            if linked_pr(c).as_deref() != Some(pr)
                || c["approved"] != true
                || c["status"] == "done"
                || c["handoff"].is_object()
                || c["other_claimants"]
                    .as_array()
                    .is_some_and(|others| !others.is_empty())
            {
                return Ok(review("unresolved_claim"));
            }
            if c["kind"] == "issue" {
                let n = c["number"].as_u64().context("Missing Issue number")?;
                if c["id"] != format!("{repo}#{n}") {
                    return Ok(review("different_repository"));
                }
                linked.push(n);
            }
            let observed = if c["holder"].is_object() && c["stamp"].is_object() {
                claim(c)
            } else if c["yielded"]["claim"]["generation"]
                .as_u64()
                .and_then(|n| n.checked_add(1))
                == Some(generation(c))
            {
                released.push(&c["yielded"]);
                c["yielded"]["claim"].clone()
            } else {
                return Ok(review("unclaimed_issue"));
            };
            if !parties.contains(&observed["holder"]) {
                parties.push(observed["holder"].clone());
            }
            claims.push(observed);
        }
        linked.sort_unstable();
        if !head.is_empty() && linked != issues {
            return Ok(review("closing_issues_changed"));
        }
        let me = party(actor);
        if !parties.contains(&me) || parties.len() < 2 {
            return Ok(review("claims_changed"));
        }
        let topic = fingerprint(&json!([pr, claims]));
        let round = fingerprint(&json!([topic, head, issues]));
        let mut history: Vec<_> = cards
            .iter()
            .flat_map(|card| card["exchanges"].as_array().into_iter().flatten())
            .filter(|entry| entry["topic"] == topic)
            .cloned()
            .collect();
        history.sort_by_cached_key(|entry| {
            serde_json::from_value::<Stamp>(entry["stamp"].clone()).ok()
        });
        let previous = history.iter().rev().find(|e| e["actor"] == me);
        let token = fingerprint(&json!([round, me, previous.map(|e| &e["id"])]));
        let mut status = json!({"ok":true,"pr":pr,"head":head,"issues":linked,"claims":claims,
            "round":round,"history":history,"token":token,"external_input":true});
        let unverified = head.is_empty();
        if unverified
            && (p.get("message").is_none()
                || p.get("report").is_some()
                || p.get("agree").is_some()
                || !released.is_empty())
        {
            status["result"] = json!("wait");
            status["reason"] = json!("cannot_confirm_open_pr");
            return Ok(status);
        }
        let reports: Vec<_> = parties
            .iter()
            .filter_map(|id| {
                history
                    .iter()
                    .rev()
                    .find(|e| e["actor"] == *id && e["report"].is_object())
                    .filter(|e| e["round"] == round)
            })
            .collect();
        let mut decision = decide(issues, &parties, &reports, actor)?;
        if !released.is_empty() {
            if released
                .iter()
                .any(|r| r["round"] != round || r["agreement"] != fingerprint(&json!(reports)))
                || decision["winner"].is_null()
                || cards
                    .iter()
                    .any(|c| c["holder"].is_object() && party(&c["holder"]) != decision["winner"])
            {
                return Ok(review("agreement_changed"));
            }
            status["reason"] = json!("agreed_clean_yield");
            status["result"] = json!(if me == decision["winner"] {
                "continue"
            } else {
                "yield"
            });
            status["winner"] = decision["winner"].clone();
            status["verify"] = Value::Array(
                cards
                    .iter()
                    .filter(|c| same(&c["holder"], actor))
                    .map(|c| json!({"card":c["id"],"generation":generation(c)}))
                    .collect(),
            );
            return Ok(status);
        }
        let outgoing = p.get("report").is_some() || p.get("message").is_some();
        ensure!(
            !outgoing || p.get("agree").is_none(),
            "Send reports separately from agreement"
        );
        if outgoing {
            if p["token"] != token {
                if previous.is_some_and(|e| {
                    e["id"] == p["token"]
                        && e["report"] == p["report"]
                        && e["message"] == p["message"]
                }) {
                    return self.coordinate(pr, head, issues, &json!({}), actor, peers);
                }
                return Ok(review("stale_response"));
            }
            if let Some(report) = p.get("report") {
                Report::parse(report, issues)?;
            }
            if let Some(message) = p.get("message") {
                ensure!(
                    message
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty() && s.len() <= 2048),
                    "Expected a message of up to 2048 bytes"
                );
            }
            let card = cards
                .iter()
                .find(|c| party(&c["holder"]) == me)
                .context("Claim changed")?;
            let entry = json!({"pr":pr,"actor":me,"topic":topic,"head":head,"round":round,"id":token,"stamp":self.store.stamp(),
                "at":now(),"report":p["report"],"message":p["message"]});
            self.write(card, actor, json!({"op":"coordinate","exchange":entry}))?;
            let mut reply = self.coordinate(pr, head, issues, &json!({}), actor, peers)?;
            reply["changed"] = json!(true);
            return Ok(reply);
        }
        if self.paused || !parties.iter().all(|h| self.present(h, peers)) {
            status["result"] = json!("wait");
            status["reason"] = json!("awaiting_reconnect");
            return Ok(status);
        }
        if let Some(agree) = p.get("agree") {
            if !agree.is_string() || decision["agreement"] != *agree {
                return Ok(review("stale_or_unauthorized_agreement"));
            }
            let releases = cards.iter().filter(|card| party(&card["holder"])==me).map(|card| {
                (card["id"].as_str().unwrap().to_owned(),json!({
                    "op":"release","base":generation(card),"owner":card["stamp"],"author":display(actor),
                    "at":now(),"note":"PR coordination: stopped, no independent changes",
                    "exchange":{"actor":me,"pr":pr},
                    "yielded":{"round":round,"agreement":agree,"claim":claim(card)}
                }))
            });
            self.store.append_many(releases)?;
            let mut reply = self.coordinate(pr, head, issues, &json!({}), actor, peers)?;
            reply["changed"] = json!(true);
            return Ok(reply);
        }
        status
            .as_object_mut()
            .unwrap()
            .append(decision.as_object_mut().unwrap());
        Ok(status)
    }
}
