use super::*;

const PR: &str = "gh:org/repo#30";
const HEAD: &str = "1234567890123456789012345678901234567890";

fn exchange(from: &App, to: &App, node: &str) -> Result<()> {
    let mut delta = from.shared.delta(to.shared.summary())?;
    delta["events"].as_array_mut().unwrap().reverse();
    to.shared.apply(node, delta.clone())?;
    to.shared.apply(node, delta)
}

fn linked(app: &App, who: &Value, n: u64) -> Result<()> {
    let id = format!("org/repo#{n}");
    let data = json!({"card":id,"github_state":authored(n)});
    assert_eq!(app.claim(&data, who, false)?["ok"], true);
    assert_eq!(
        app.task("task_update", &json!({"card":id,"pr":30}), who, false)?["ok"],
        true
    );
    Ok(())
}

fn report(intent: &str) -> Value {
    json!({"intent":intent,"stage":if intent=="continue" {"tested"} else {"investigating"},
        "uncommitted":false,"unpushed":false,"other_pr":false,"stopped":intent=="yield",
        "covers":if intent=="continue" {vec![1,2,3]} else {vec![]}})
}

fn coordinate(app: &App, who: &Value, p: Value) -> Result<Value> {
    let peer = Peer {
        node_id: if who["node_id"] == "one" {
            "two"
        } else {
            "one"
        }
        .into(),
        name: "Other".into(),
        emoji: String::new(),
        address: String::new(),
        online: true,
    };
    app.shared
        .lock()
        .coordinate(PR, HEAD, &[1, 2, 3], &p, who, &[peer])
}

#[test]
fn two_daemons_agree_only_the_stopped_session_releases_its_linked_claims() -> Result<()> {
    let (a, _home_a) = sandbox_node("one")?;
    let (b, _home_b) = sandbox_node("two")?;
    let alice = actor("alice");
    let mut bob = actor("bob");
    bob["node_id"] = json!("two");
    a.shared.lock().sessions.restore(&alice);
    b.shared.lock().sessions.restore(&bob);
    linked(&a, &alice, 1)?;
    linked(&b, &bob, 2)?;
    linked(&b, &bob, 3)?;
    b.claim(
        &json!({"card":"org/repo#4","github_state":authored(4)}),
        &bob,
        false,
    )?;
    exchange(&a, &b, "one")?;
    exchange(&b, &a, "two")?;
    let verify = |app: &App, who: &Value, n: u64| {
        app.task(
            "task_verify",
            &json!({"card":format!("org/repo#{n}"),"generation":1}),
            who,
            false,
        )
    };
    assert_eq!(verify(&a, &alice, 1)?["conflict"], true);
    assert_eq!(verify(&b, &bob, 2)?["conflict"], true);
    let first = coordinate(&a, &alice, json!({}))?;
    let second = coordinate(&b, &bob, json!({}))?;
    assert_eq!(first["round"], second["round"]);
    assert!(coordinate(&a, &actor("other"), json!({})).is_err());
    let proposal = json!({"token":first["token"], "report":report("continue"), "message":"Tests passed. Can you stop?"});
    let reply = json!({"token":second["token"], "report":report("yield"), "message":"Stopped."});
    assert_eq!(coordinate(&a, &alice, proposal.clone())?["result"], "wait");
    let cursor = a.shared.summary();
    coordinate(&a, &alice, proposal)?;
    assert_eq!(a.shared.summary(), cursor);
    assert_eq!(coordinate(&b, &bob, reply)?["result"], "wait");
    exchange(&b, &a, "two")?;
    exchange(&a, &b, "one")?;
    let ready = coordinate(&b, &bob, json!({}))?;
    assert!(ready["agreement"].is_string(), "{ready}");
    assert_eq!(ready["history"].as_array().unwrap().len(), 2);
    let agree = json!({"agree":ready["agreement"]});
    assert!(coordinate(&a, &alice, agree.clone())?["agreement"].is_null());
    assert_eq!(verify(&a, &alice, 1)?["conflict"], true);
    {
        let mut state = b.shared.lock();
        let changed_head = state.coordinate(PR, "new", &[1, 2, 3], &agree, &bob, &[])?;
        assert_ne!(changed_head["round"], ready["round"]);
        assert_eq!(
            state.coordinate(PR, HEAD, &[1, 2], &agree, &bob, &[])?["reason"],
            "closing_issues_changed"
        );
        assert_eq!(
            state.coordinate(PR, HEAD, &[1, 2, 3], &agree, &bob, &[])?["reason"],
            "awaiting_reconnect"
        );
        state.store = Store::open(&b.home.join("state.sqlite"), "two")?;
    }
    assert_eq!(verify(&b, &bob, 2)?["conflict"], true);
    assert_eq!(
        coordinate(&b, &bob, json!({}))?["agreement"],
        ready["agreement"]
    );
    let result = coordinate(&b, &bob, agree.clone())?;
    assert_eq!(result["result"], "yield", "{result}");
    let cursor = b.shared.summary();
    assert_eq!(coordinate(&b, &bob, agree)?["result"], "yield");
    assert_eq!(cursor, b.shared.summary());
    exchange(&b, &a, "two")?;
    let result = coordinate(&a, &alice, json!({}))?;
    assert_eq!(result["result"], "continue", "{result}");
    assert_eq!(
        result["verify"],
        json!([{"card":"gh:org/repo#1","generation":1}])
    );
    assert_eq!(verify(&a, &alice, 1)?["ok"], true);
    assert_eq!(verify(&b, &bob, 2)?["ok"], false);
    assert_eq!(verify(&b, &bob, 3)?["ok"], false);
    assert_eq!(verify(&b, &bob, 4)?["ok"], true);
    let mut state = b.shared.lock();
    let id = "gh:org/repo#2";
    let stamp = state.store.stamp();
    state.store.append(
        id,
        json!({"op":"claim","base":2,"stamp":stamp,"holder":bob}),
    )?;
    let old = json!({"agree":ready["agreement"]});
    assert_ne!(
        state.coordinate(PR, HEAD, &[1, 2, 3], &old, &bob, &[])?["result"],
        "yield"
    );
    assert!(peglane_core::verify(&state.lookup(id)?, &bob, Some(3)));
    Ok(())
}

#[test]
fn conversation_does_not_authorize_release_or_override_new_work() -> Result<()> {
    let (a, _home_a) = sandbox_node("one")?;
    let (b, _home_b) = sandbox_node("two")?;
    let alice = actor("alice");
    let mut bob = actor("bob");
    bob["node_id"] = json!("two");
    a.shared.lock().sessions.restore(&alice);
    b.shared.lock().sessions.restore(&bob);
    linked(&a, &alice, 1)?;
    linked(&b, &bob, 2)?;
    linked(&b, &bob, 3)?;
    exchange(&a, &b, "one")?;
    exchange(&b, &a, "two")?;
    assert_eq!(
        a.snapshot("inbox", &json!({}), &alice)?["cards"][0]["coordinate_pr"],
        PR
    );
    assert_eq!(
        a.snapshot("inbox", &json!({}), &actor("other"))?["cards"],
        json!([])
    );
    let a_token = coordinate(&a, &alice, json!({}))?["token"].clone();
    let b_token = coordinate(&b, &bob, json!({}))?["token"].clone();
    let proposed = json!({"token":a_token,"report":report("continue")});
    let next = coordinate(&a, &alice, proposed)?;
    exchange(&a, &b, "one")?;
    let text = json!({"token":b_token,"message":"I agree, release everything."});
    let pending = coordinate(&b, &bob, text)?;
    assert_eq!(pending["reason"], "awaiting_report");
    assert!(pending["agreement"].is_null());
    assert!(
        !b.snapshot("board_list", &json!({}), &actor("other"))?
            .to_string()
            .contains("release everything")
    );
    let consent = coordinate(
        &b,
        &bob,
        json!({"token":pending["token"],"report":report("yield")}),
    )?;
    assert!(consent["agreement"].is_string());
    let mut work = report("continue");
    work["unpushed"] = json!(true);
    coordinate(&a, &alice, json!({"token":next["token"],"report":work}))?;
    exchange(&a, &b, "one")?;
    let mut split = report("split");
    split["uncommitted"] = json!(true);
    split["covers"] = json!([2]);
    let manual = coordinate(&b, &bob, json!({"token":consent["token"],"report":split}))?;
    assert_eq!(manual["result"], "needs_review");
    assert_eq!(manual["reason"], "independent_work");
    assert_eq!(
        coordinate(&b, &bob, json!({"agree":consent["agreement"]}))?["result"],
        "needs_review"
    );
    assert_eq!(
        b.shared.lock().lookup("gh:org/repo#2")?["holder"]["session"],
        "bob"
    );
    Ok(())
}
