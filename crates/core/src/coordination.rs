//! Agreement on a PR is separate from approval, handoff and same-card arbitration.
//! Only the yielding owner can commit an agreement, against the exact reports it saw.
use crate::{generation, github_id, same, session_identity};
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn hide(card: &mut Value) {
    if let Some(fields) = card.as_object_mut() {
        fields.remove("exchanges");
        fields.remove("yielded");
    }
}

pub fn party(actor: &Value) -> Value {
    let mut id = session_identity(actor);
    id["run_id"] = actor["run_id"].clone();
    id
}

pub fn claim(card: &Value) -> Value {
    json!({"card":card["id"],"holder":party(&card["holder"]),
        "generation":generation(card),"owner":card["stamp"]})
}

pub fn linked_pr(card: &Value) -> Option<String> {
    match card["kind"].as_str()? {
        "issue" => Some(github_id(card, card["pr"].as_u64()?)),
        "pr" => Some(card["id"].as_str()?.to_owned()),
        _ => None,
    }
}

pub(crate) fn matches_claim(card: &Value, action: &Value) -> bool {
    card["holder"].is_object()
        && card["stamp"].is_object()
        && action["owner"] == card["stamp"]
        && action["base"] == generation(card)
        && action["exchange"]["actor"] == party(&card["holder"])
        && linked_pr(card).is_some_and(|pr| action["exchange"]["pr"] == pr)
}

/// Binds a response to one observation. These IDs are not bearer credentials.
pub fn fingerprint(value: &Value) -> String {
    blake3::hash(value.to_string().as_bytes())
        .to_hex()
        .to_string()
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Intent {
    Continue,
    Yield,
    Split,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Investigating,
    Implementing,
    Committed,
    Published,
    Tested,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    intent: Intent,
    stage: Stage,
    uncommitted: bool,
    unpushed: bool,
    other_pr: bool,
    stopped: bool,
    covers: Vec<u64>,
}

impl Report {
    pub fn parse(value: &Value, issues: &[u64]) -> Result<Self> {
        let mut report: Self = serde_json::from_value(value.clone())?;
        report.covers.sort_unstable();
        ensure!(
            report.covers.len() <= issues.len()
                && report.covers.windows(2).all(|w| w[0] != w[1])
                && report.covers.iter().all(|n| issues.contains(n)),
            "Invalid issue coverage"
        );
        Ok(report)
    }

    fn independent_work(&self) -> bool {
        self.uncommitted || self.unpushed || self.other_pr
    }
}

/// Missing reports and absence are never votes. The caller supplies current presence
/// only when deciding whether to commit, never when replaying a committed release.
pub fn decide(
    issues: &[u64],
    parties: &[Value],
    reports: &[&Value],
    actor: &Value,
) -> Result<Value> {
    let review = |reason| json!({"result":"needs_review","reason":reason});
    if parties.len() != 2 {
        return Ok(review("multiple_owners"));
    }
    if reports.len() != parties.len() {
        return Ok(json!({"result":"wait","reason":"awaiting_report"}));
    }
    let mut winner = None;
    let mut yielding = None;
    for entry in reports {
        let report = Report::parse(&entry["report"], issues)?;
        if report.independent_work() {
            return Ok(review("independent_work"));
        }
        match report.intent {
            Intent::Continue
                if report.covers == issues
                    && !report.stopped
                    && matches!(report.stage, Stage::Published | Stage::Tested) =>
            {
                winner = Some(&entry["actor"])
            }
            Intent::Yield if report.stopped && report.covers.is_empty() => {
                yielding = Some(&entry["actor"])
            }
            Intent::Split => return Ok(review("split_proposed")),
            _ => return Ok(review("check_coverage_and_stop")),
        }
    }
    let (Some(winner), Some(yielding)) = (winner, yielding) else {
        return Ok(review("incompatible_proposals"));
    };
    let mut decision = json!({"result":"wait","reason":"awaiting_agreement","winner":winner});
    if same(actor, yielding) && actor["run_id"] == yielding["run_id"] {
        decision["agreement"] = json!(fingerprint(&json!(reports)));
    }
    Ok(decision)
}
