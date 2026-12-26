use crate::{Stamp, addressed, generation, same};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;

/// Voting is independent of the transport. Only hold this lock while comparing
/// clocks and collecting local state, never while waiting for another voter.
#[derive(Default)]
pub struct Ballots(HashMap<String, Value>);

pub trait Arbiter {
    fn begin(&mut self, proposal: &Value) -> Result<Option<Value>>;
    fn vote(&self, card: &Value, proposal: &Value) -> Result<Value>;
    fn finish(&mut self, id: &str);
}

pub fn denied(id: &str, holder: &Value, reason: &str) -> Value {
    json!({"ok":false,"result":"denied","card":id,"reason":reason,"holder":holder})
}

pub fn granted(card: &Value, unconfirmed: &[String]) -> Value {
    json!({"ok":true,"result":"granted","card":card["id"],"generation":card["generation"],"holder":card["holder"],"unconfirmed":unconfirmed,"conflict":card["conflict"]})
}

/// A vote and the later event replay must both refer to the approved content.
/// A peer may have learned of an edit or reassignment while the sender was offline.
pub(crate) fn permits_claim(card: &Value, proposal: &Value) -> bool {
    let transfer = proposal["handoff"] == true;
    if (transfer || card["kind"] == "request")
        && (card["approved"] != true
            || !proposal["approval_hash"].is_string()
            || proposal["approval_hash"] != card["approval_hash"])
    {
        return false;
    }
    if transfer {
        card["holder"].is_object()
            && card["handoff"]["approved"] == true
            && addressed(&card["handoff"]["to"], &proposal["holder"])
    } else {
        addressed(&card["to"], &proposal["holder"])
    }
}

impl Ballots {
    /// A pending claim by a different session for the same canonical PR,
    /// even when the sessions are working on different closing Issues.
    pub fn pr_contender(&self, pr: &str, actor: &Value) -> Option<&Value> {
        self.0
            .values()
            .find(|other| other["pr_id"] == pr && !same(&other["holder"], actor))
    }

    fn contender(&self, id: &str, proposal: &Value) -> Option<&Value> {
        self.0
            .get(id)
            .or_else(|| self.pr_contender(proposal["pr_id"].as_str()?, &proposal["holder"]))
    }
}

impl Arbiter for Ballots {
    fn begin(&mut self, p: &Value) -> Result<Option<Value>> {
        let id = p["card"].as_str().context("no card")?;
        if let Some(other) = self.contender(id, p) {
            return Ok(Some(denied(
                id,
                &other["holder"],
                "A local claim is in progress",
            )));
        }
        self.0.insert(id.into(), p.clone());
        Ok(None)
    }

    fn vote(&self, card: &Value, p: &Value) -> Result<Value> {
        let id = p["card"].as_str().context("missing card")?;
        if card["status"] == "done"
            || p["base"].as_u64().unwrap_or(0) < generation(card)
            || !permits_claim(card, p)
            || (card["holder"].is_object()
                && !(p["replace"] == true
                    && p["owner"] == card["stamp"]
                    && p["base"] == card["generation"]))
        {
            return Ok(denied(
                id,
                &card["holder"],
                "Remote claim or newer generation",
            ));
        }
        if let Some(own) = self.contender(id, p) {
            let ours = serde_json::from_value::<Stamp>(own["stamp"].clone())?;
            let theirs = serde_json::from_value::<Stamp>(p["stamp"].clone())?;
            if ours <= theirs {
                return Ok(denied(id, &own["holder"], "Another claim has priority"));
            }
        }
        Ok(json!({"ok":true}))
    }

    fn finish(&mut self, id: &str) {
        self.0.remove(id);
    }
}

pub fn verify(card: &Value, actor: &Value, expected: Option<u64>) -> bool {
    same(&card["holder"], actor) && expected.is_none_or(|n| n == generation(card))
}

pub fn can_resume(card: &Value, actor: &Value) -> bool {
    let holder = &card["holder"];
    holder["node_id"] == actor["node_id"]
        && holder["state"] == "interrupted"
        && actor["cwd"]
            .as_str()
            .is_some_and(|cwd| !cwd.is_empty() && holder["cwd"] == cwd)
}

/// Fail closed on a malformed gh result. A linked PR may be reviewed directly,
/// but the same issue must not be picked up for new implementation work.
pub fn github_check(id: &str, state: &Value) -> Result<Option<Value>> {
    ensure!(state.is_object(), "Expected a GitHub state object");
    let status = state["state"].as_str().context("Missing GitHub state")?;
    let assignee = state["assignee"]
        .as_str()
        .context("Missing GitHub assignee")?;
    ensure!(
        matches!(assignee, "none" | "self" | "other"),
        "Invalid GitHub assignee"
    );
    let pr = &state["pr"];
    ensure!(
        pr.is_null() || pr.is_boolean() || pr.is_u64(),
        "Invalid GitHub PR"
    );
    if !status.eq_ignore_ascii_case("open")
        || assignee == "other"
        || (state["kind"] != "pr" && (pr.is_number() || pr == true))
    {
        return Ok(Some(denied(
            id,
            &Value::Null,
            "Closed, assigned to someone else or already has an open PR",
        )));
    }
    if state["kind"] != "pr" && (assignee == "self" || state["branch"] == true) {
        return Ok(Some(
            json!({"ok":false,"result":"needs_confirmation","card":id,"reason":"Check the existing assignment or linked branch with the user"}),
        ));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn assignment_guard() {
        let check = |a: &str, p: bool| {
            github_check("a", &json!({"state":"OPEN","assignee":a,"pr":p})).unwrap()
        };
        assert!(check("none", false).is_none());
        assert_eq!(check("other", false).unwrap()["result"], "denied");
        assert_eq!(
            check("self", false).unwrap()["result"],
            "needs_confirmation"
        );
        assert_eq!(check("self", true).unwrap()["result"], "denied");
        assert!(github_check("a", &json!({})).is_err());
    }
    #[test]
    fn concurrent_pr_claims_contend_across_different_closing_issues() {
        let mut votes = Ballots::default();
        let proposal = |card, node| {
            json!({"card":card, "pr_id":"gh:o/r#27","base":0,
            "stamp":{"millis":1,"counter":0,"node":node},"holder":{"node_id":node,"session":node}})
        };
        let a = proposal("gh:o/r#14", "a");
        let b = proposal("gh:o/r#15", "b");
        assert!(votes.begin(&a).unwrap().is_none());
        assert_eq!(votes.begin(&b).unwrap().unwrap()["ok"], false);
        assert_eq!(votes.vote(&Value::Null, &b).unwrap()["ok"], false);
        votes.finish("gh:o/r#14");
        assert_eq!(votes.vote(&Value::Null, &b).unwrap()["ok"], true);
    }

    #[test]
    fn simultaneous_vote_uses_node_tiebreaker() {
        let p = |node: &str| json!({"card":"R1","base":0,"stamp":{"millis":1,"counter":0,"node":node},"holder":{"node":node}});
        let (mut a, mut b) = (Ballots::default(), Ballots::default());
        a.begin(&p("a")).unwrap();
        b.begin(&p("b")).unwrap();
        assert_eq!(
            a.vote(&Value::Null, &p("b")).unwrap()["holder"]["node"],
            "a"
        );
        assert_eq!(b.vote(&Value::Null, &p("a")).unwrap()["ok"], true);
    }

    #[test]
    fn votes_check_both_content_and_destination_after_reassignment() {
        let ballots = Ballots::default();
        let mut card = json!({
            "kind":"request","approved":true,"approval_hash":"original",
            "to":{"os":"macos","provider":"codex"},"generation":0
        });
        let mut proposal = json!({
            "card":"R1","base":0,"approval_hash":"original",
            "holder":{"node":"Mac","os":"macos","provider":"codex"}
        });
        let allowed =
            |card: &Value, proposal: &Value| ballots.vote(card, proposal).unwrap()["ok"] == true;
        assert!(allowed(&card, &proposal));
        card["approved"] = json!(false);
        assert!(!allowed(&card, &proposal));
        card["approved"] = json!(true);
        card["approval_hash"] = json!("changed");
        assert!(!allowed(&card, &proposal));
        proposal["approval_hash"] = json!("changed");
        card["to"]["provider"] = json!("claude-code");
        assert!(!allowed(&card, &proposal));

        card["holder"] = json!({"node":"Desk"});
        card["stamp"] = json!({"node":"win","millis":1,"counter":0});
        card["generation"] = json!(1);
        card["handoff"] = json!({"to":{"node":"Mac"},"approved":true});
        proposal["owner"] = card["stamp"].clone();
        proposal["base"] = json!(1);
        proposal["replace"] = json!(true);
        proposal["handoff"] = json!(true);
        assert!(allowed(&card, &proposal));
        card["handoff"]["approved"] = json!(false);
        assert!(!allowed(&card, &proposal));
        card["handoff"]["approved"] = json!(true);
        proposal["holder"]["node"] = json!("Other");
        assert!(!allowed(&card, &proposal));
        proposal["holder"]["node"] = json!("Mac");
        card["approval_hash"] = json!("changed again");
        assert!(!allowed(&card, &proposal));
    }
}
