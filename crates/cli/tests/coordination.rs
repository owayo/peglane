//! Exercise the real CLI, MCP stdio server, OS-specific IPC, durable state and Noise transport.
//! No login task, user settings, AI session or GitHub connection is required.
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Barrier, mpsc},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

const ISSUE: &str = "ACME/Sample#12";
const CLAIM: &[&str] = &[
    "claim",
    ISSUE,
    "--github-state",
    r#"{"state":"open","assignee":"none"}"#,
];

fn command(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_peglane"));
    cmd.current_dir(home)
        .env("PEGLANE_HOME", home)
        .env_remove("PEGLANE_RUN")
        .env_remove("PEGLANE_CARD")
        .env_remove("CODEX_THREAD_ID")
        .stdin(Stdio::null());
    cmd
}

fn cli(home: &Path, args: &[&str]) -> (i32, Value) {
    let output = command(home).args(args).arg("--json").output().unwrap();
    let body = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|e| panic!("{args:?} did not return JSON: {e}, {output:?}"));
    (output.status.code().unwrap(), body)
}

struct Node {
    home: TempDir,
    child: Option<Child>,
}

impl Node {
    fn new(name: &str, key: &str, port: u16, peer: Option<u16>) -> Self {
        let home = tempfile::tempdir().unwrap();
        let settings = json!({
            "node_id":Uuid::new_v4().to_string(), "name":name,
            "configured":true, "group_key":key, "port":port, "discovery":false,
            "manual_peers":peer.map(|p| format!("127.0.0.1:{p}")).as_slice(),
        });
        fs::write(home.path().join("settings.json"), settings.to_string()).unwrap();
        Self { home, child: None }
    }

    fn start(&mut self) {
        assert!(self.child.is_none());
        self.child = Some(command(self.home.path()).arg("daemon").spawn().unwrap());
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn run(&self, args: &[&str], expected: i32) -> Value {
        let (code, response) = cli(self.home.path(), args);
        assert_eq!(code, expected, "{args:?}: {response}");
        response
    }

    // Wait for a state transition instead of assuming a startup or sync speed.
    fn until(&self, args: &[&str], ready: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let (code, response) = cli(self.home.path(), args);
            if code == 0 && ready(&response) {
                return response;
            }
            assert!(Instant::now() < deadline, "{args:?} timed out: {response}");
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn online(&self) -> Value {
        self.until(&["status"], |s| s["peers"][0]["online"] == true)["session"].clone()
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.stop();
    }
}

#[test]
fn absent_daemon_fails_closed_in_an_isolated_home() {
    let home = tempfile::tempdir().unwrap();
    let (code, response) = cli(home.path(), CLAIM);
    assert_eq!(code, 3, "{response}");
    assert_eq!(response["ok"], false);
}

#[cfg(windows)]
#[test]
fn setup_waits_for_the_installed_daemon_and_rejects_another_copy() {
    let mut node = Node::new("Desk", &peglane_net::new_key().unwrap(), 0, None);
    let probe = || {
        let mut cmd = command(node.home.path());
        cmd.arg("check-daemon");
        cmd
    };
    assert!(!probe().output().unwrap().status.success());
    assert!(!node.home.path().join("daemon.lock").exists());

    let mut waiting = probe().arg("--wait").spawn().unwrap();
    assert!(waiting.try_wait().unwrap().is_none());
    node.start();
    assert!(waiting.wait().unwrap().success());
    assert!(
        command(node.home.path())
            .arg("check-daemon")
            .status()
            .unwrap()
            .success()
    );
    node.run(&["status"], 0);

    let portable = node.home.path().join("peglane.exe");
    fs::copy(env!("CARGO_BIN_EXE_peglane"), &portable).unwrap();
    let other = Command::new(portable)
        .env("PEGLANE_HOME", node.home.path())
        .args(["check-daemon", "--wait"])
        .output()
        .unwrap();
    assert!(!other.status.success());
    assert!(String::from_utf8_lossy(&other.stderr).contains("different copy"));
}

#[test]
fn confirmed_claim_and_completed_release_require_matching_github_state() {
    let mut node = Node::new("Desk", &peglane_net::new_key().unwrap(), 0, None);
    node.start();
    node.until(&["status"], |s| s["ok"] == true);
    let assigned = r#"{"state":"open","assignee":"self","branch":true}"#;
    assert_eq!(
        node.run(&["claim", ISSUE, "--github-state", assigned], 1)["result"],
        "needs_confirmation"
    );
    for blocked in [
        r#"{"state":"open","assignee":"other"}"#,
        r#"{"state":"open","assignee":"self","pr":42}"#,
        r#"{"state":"closed","assignee":"self"}"#,
    ] {
        assert_eq!(
            node.run(
                &["claim", ISSUE, "--confirmed", "--github-state", blocked],
                1
            )["result"],
            "denied"
        );
    }
    node.run(
        &["claim", ISSUE, "--confirmed", "--github-state", assigned],
        0,
    );
    // A reason alone is always a free-form note, even if it says "merged".
    node.run(&["release", ISSUE, "--reason", "merged"], 0);
    assert_eq!(node.run(&["show", ISSUE], 0)["card"]["status"], "todo");
    let grant = node.run(CLAIM, 0);
    let generation = grant["generation"].to_string();
    let finish = |state: &str, expected| {
        node.run(
            &[
                "release",
                ISSUE,
                "--generation",
                &generation,
                "--completed",
                "--reason",
                "merged",
                "--github-state",
                state,
            ],
            expected,
        )
    };
    for state in ["open", "merged"] {
        assert_eq!(
            finish(&json!({"state":state}).to_string(), 1)["result"],
            "denied"
        );
    }
    node.run(&["verify", ISSUE, "--generation", &generation], 0);
    finish(r#"{"state":"closed"}"#, 0);
    let card = &node.run(&["show", ISSUE], 0)["card"];
    assert_eq!(card["status"], "done");
    assert!(card["holder"].is_null());
    assert_eq!(
        card["generation"],
        grant["generation"].as_u64().unwrap() + 1
    );
}

fn pair() -> (Node, Node) {
    let sockets = [0, 1].map(|_| TcpListener::bind(("127.0.0.1", 0)).unwrap());
    let [p, q] = sockets.each_ref().map(|s| s.local_addr().unwrap().port());
    let key = peglane_net::new_key().unwrap();
    (
        Node::new("Win", &key, p, Some(q)),
        Node::new("Mac", &key, q, Some(p)),
    )
}

struct Mcp {
    child: Child,
    replies: mpsc::Receiver<String>,
    id: u64,
}

impl Mcp {
    fn start(node: &Node, conversation: Option<&str>) -> Self {
        let mut cmd = command(node.home.path());
        if let Some(id) = conversation {
            cmd.env("CODEX_THREAD_ID", id);
        }
        let mut child = cmd
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, replies) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            replies,
            id: 0,
        }
    }

    fn send(&mut self, request: Value) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{request}").unwrap();
    }

    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}));
        let line = self.replies.recv_timeout(Duration::from_secs(30)).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], self.id, "{reply}");
        assert_eq!(reply["jsonrpc"], "2.0");
        reply
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let reply = self.rpc("tools/call", json!({"name":name, "arguments":arguments}));
        assert_eq!(reply["result"]["isError"], false, "{name}: {reply}");
        let result = if name == "board_list" {
            serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
        } else {
            reply["result"]["structuredContent"].clone()
        };
        assert_eq!(result["ok"], true, "{name}: {reply}");
        assert_eq!(result["external_input"], true);
        result
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn concurrent_mcp_bridges_keep_pending_requests_in_their_own_conversations() {
    // Run both bridges under the same Codex parent regardless of which
    // terminal or agent launched Cargo. Leave other CLI/MCP tests untouched.
    let exe = std::env::current_exe().unwrap();
    let name = format!("codex{}", std::env::consts::EXE_SUFFIX);
    if !exe.ends_with(&name) {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join(name);
        fs::copy(exe, &parent).unwrap();
        let test = "concurrent_mcp_bridges_keep_pending_requests_in_their_own_conversations";
        let output = Command::new(parent)
            .args(["--exact", test])
            .output()
            .unwrap();
        // A stale --exact filter would also exit successfully with zero tests.
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains(test),
            "{output:?}"
        );
        return;
    }
    let mut node = Node::new("Desk", &peglane_net::new_key().unwrap(), 0, None);
    node.start();
    node.until(&["status"], |s| s["ok"] == true);
    let mut clients = ["chat-a", "chat-b"].map(|id| {
        let mut mcp = Mcp::start(&node, Some(id));
        mcp.rpc(
            "initialize",
            json!({"clientInfo":{"name":"codex","version":"1"},
                "capabilities":{},"protocolVersion":"2025-06-18"}),
        );
        mcp.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        let session = mcp.call("whoami", json!({}))["session"].clone();
        assert_eq!(session["provider"], "codex");
        assert_eq!(session["session"], id);
        (mcp, session)
    });
    let start = Barrier::new(clients.len());
    thread::scope(|scope| {
        for (mcp, session) in &mut clients {
            let start = &start;
            scope.spawn(move || {
                start.wait();
                mcp.call(
                    "request_create",
                    json!({"title":session["session"],"to":{}}),
                );
            });
        }
    });
    for (mcp, session) in &mut clients {
        let board = mcp.call("board_list", json!({}));
        assert_eq!(board["cards"].as_array().unwrap().len(), 1);
        assert_eq!(board["cards"][0]["title"], session["session"]);
        assert_eq!(
            mcp.call("whoami", json!({}))["session"]["run_id"],
            session["run_id"]
        );
    }
}

#[test]
fn mcp_tools_control_the_same_board_as_the_cli_and_require_human_approval() {
    let mut node = Node::new("Desk", &peglane_net::new_key().unwrap(), 0, None);
    node.start();
    node.until(&["status"], |s| s["ok"] == true);
    let mut mcp = Mcp::start(&node, None);
    let hello = mcp.rpc(
        "initialize",
        json!({
            "clientInfo":{"name":"codex","version":"1"},
            "capabilities":{},"protocolVersion":"2025-06-18"
        }),
    );
    assert_eq!(hello["result"]["serverInfo"]["name"], "peglane");
    mcp.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let catalog = mcp.rpc("tools/list", json!({}));
    assert_eq!(catalog["result"]["tools"].as_array().unwrap().len(), 13);

    let session = mcp.call("whoami", json!({}));
    let claim = mcp.call(
        "task_claim",
        json!({
            "card":ISSUE, "github_state":{"state":"open", "assignee":"none","title":"入力欄の修正"}
        }),
    );
    assert_eq!(claim["result"], "granted");
    assert_eq!(claim["holder"]["session"], session["session"]["session"]);
    let owned = json!({"card":claim["card"],"generation":claim["generation"]});
    let list = mcp.call("board_list", json!({"mine":true,"column":"doing"}));
    assert_eq!(list["cards"][0]["id"], "gh:acme/sample#12");
    mcp.call("task_verify", owned.clone());
    mcp.call(
        "task_update",
        json!({"card":ISSUE,"generation":claim["generation"],"pr":47,"note":"修正済み"}),
    );
    let detail = mcp.call("task_get", json!({"card":"acme/sample#47"}));
    assert_eq!(
        detail["card"]["thread"].as_array().unwrap().last().unwrap()["note"],
        "修正済み"
    );
    let board = node.run(&["board", "--repo", "acme/sample"], 0);
    assert_eq!(board["cards"][0]["status"], "review");
    assert_eq!(board["cards"][0]["pr"], 47);

    let home = node.home.path();
    fs::write(home.join("sample.txt"), "確認用").unwrap();
    let file = mcp.call("attachment_add", json!({"card":ISSUE,"path":"sample.txt"}));
    mcp.call(
        "attachment_save",
        json!({"card":ISSUE,"hash":file["attachment"]["hash"],"path":"copy.txt"}),
    );
    assert_eq!(fs::read_to_string(home.join("copy.txt")).unwrap(), "確認用");

    let request = mcp.call(
        "request_create",
        json!({"title":"確認してください","parent":ISSUE,"to":{}}),
    );
    assert_eq!(request["approved"], false);
    assert_eq!(mcp.call("inbox", json!({}))["cards"], json!([]));
    let forbidden = mcp.rpc(
        "tools/call",
        json!({"name":"approve","arguments":{"card":request["card"]}}),
    );
    assert_eq!(forbidden["error"]["code"], -32602);
    let forbidden = mcp.rpc(
        "tools/call",
        json!({"name":"forget_peer","arguments":{"node_id":"other"}}),
    );
    assert_eq!(forbidden["error"]["code"], -32602);
    let pending = mcp.call("task_get", json!({"card":request["card"]}));
    assert_eq!(pending["card"]["approved"], false);
    mcp.call(
        "task_handoff",
        json!({"card":ISSUE,"to":{"os":"macos"},"note":"引き継ぎ"}),
    );
    let detail = mcp.call("task_get", json!({"card":ISSUE}));
    assert_eq!(detail["card"]["handoff"]["approved"], false);
    mcp.call("task_release", owned);
    assert!(node.run(&["show", ISSUE], 0)["card"]["holder"].is_null());
}

#[test]
fn removing_an_offline_peer_stops_votes_until_it_reconnects() {
    let (mut desk, mut mac) = pair();
    desk.start();
    mac.start();
    let peers = desk.until(&["peers"], |r| r["peers"][0]["online"] == true);
    let id = peers["peers"][0]["node_id"].as_str().unwrap();
    let forget = ["forget-peer", id];
    let (code, reply) = cli(desk.home.path(), &forget);
    assert_ne!(code, 0);
    assert!(reply["reason"].as_str().unwrap().contains("online"));
    mac.run(CLAIM, 0);
    let original = desk.until(&["show", ISSUE], |r| r["card"]["holder"]["node_id"] == id);
    mac.stop();
    desk.stop();

    // Deleting a manual address alone leaves the registered PC in the vote.
    let path = desk.home.path().join("settings.json");
    let mut settings: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    settings["manual_peers"] = json!([]);
    fs::write(path, settings.to_string()).unwrap();
    desk.start();
    let saved = desk.until(&["peers"], |r| r["peers"][0]["online"] == false);
    assert_eq!(saved["peers"][0]["node_id"], id);
    let claim = |node: &Node, card: &str| {
        node.run(&["claim", card, CLAIM[2], CLAIM[3]], 0)["unconfirmed"].clone()
    };
    assert_eq!(claim(&desk, "ACME/Sample#13"), json!(["Mac"]));
    assert_eq!(desk.run(&forget, 0)["peers"], json!([]));
    assert_eq!(desk.run(&["status"], 0)["peers"], json!([]));
    assert_eq!(claim(&desk, "ACME/Sample#14"), json!([]));
    desk.stop();
    desk.start();
    let restarted = desk.until(&["status"], |r| r["ok"] == true);
    assert_eq!(restarted["peers"], json!([]));
    let card = desk.run(&["show", ISSUE], 0);
    assert_eq!(card["card"]["holder"]["node_id"], id);
    assert_eq!(card["card"]["thread"], original["card"]["thread"]);

    // The other computer still has the desktop address and the group key.
    mac.start();
    let rejoined = desk.until(&["peers"], |r| r["peers"][0]["online"] == true);
    assert_eq!(rejoined["peers"][0]["node_id"], id);
    assert_eq!(claim(&desk, "ACME/Sample#15"), json!([]));
}

#[test]
fn partitioned_claims_expose_the_conflict_and_converge_on_the_earlier_owner() {
    let (mut first, mut second) = pair();
    first.start();
    first.until(&["status"], |s| s["ok"] == true);
    let grant = first.run(CLAIM, 0);
    first.stop();

    // No overlapping daemon lifetimes until both sides have persisted a claim.
    second.start();
    second.until(&["status"], |s| s["ok"] == true);
    let assigned = second.run(
        &[
            "claim",
            ISSUE,
            "--github-state",
            r#"{"state":"open","assignee":"self"}"#,
        ],
        1,
    );
    assert_eq!(assigned["result"], "needs_confirmation");
    assert_eq!(second.run(CLAIM, 0)["result"], "granted");
    first.start();
    for node in [&first, &second] {
        let response = node.until(&["show", ISSUE], |r| r["card"]["conflict"] == true);
        for field in ["node_id", "session"] {
            assert_eq!(response["card"]["holder"][field], grant["holder"][field]);
        }
    }
    assert_eq!(second.run(&["verify", ISSUE], 1)["result"], "denied");
}

#[test]
fn one_owner_across_concurrent_claims_owner_change_and_reconnect() {
    let (mut left, mut right) = pair();
    left.start();
    right.start();
    let left_session = left.online();
    let right_session = right.online();

    let barrier = Barrier::new(2);
    let claim = |node: &Node| {
        barrier.wait();
        cli(node.home.path(), CLAIM)
    };
    let (a, b) = thread::scope(|s| {
        let first = s.spawn(|| claim(&left));
        let second = claim(&right);
        (first.join().unwrap(), second)
    });
    let (old, next, owner, successor, grant, denial) = match (a.0, b.0) {
        (0, 1) => (&mut left, &mut right, left_session, right_session, a.1, b.1),
        (1, 0) => (&mut right, &mut left, right_session, left_session, b.1, a.1),
        _ => panic!("expected exactly one grant: {a:?}, {b:?}"),
    };
    assert_eq!(grant["result"], "granted");
    assert_eq!(grant["card"], "gh:acme/sample#12");
    assert_eq!(denial["result"], "denied");
    for field in ["node", "provider", "session"] {
        assert!(owner[field].is_string(), "{owner}");
        assert_eq!(denial["holder"][field], owner[field], "{denial}");
    }
    let generation = grant["generation"].as_u64().unwrap();
    next.until(&["show", ISSUE], |r| {
        r["card"]["holder"]["node_id"] == owner["node_id"] && r["card"]["generation"] == generation
    });
    assert_eq!(old.run(&["verify", ISSUE], 0)["generation"], generation);
    assert_eq!(next.run(&["verify", ISSUE], 1)["result"], "denied");

    // Reassign through public commands, then try both the old actor and a
    // delayed message carrying an obsolete generation from the new actor.
    old.run(&["release", ISSUE], 0);
    next.until(&["show", ISSUE], |r| r["card"]["holder"].is_null());
    let claimed = next.run(CLAIM, 0);
    assert!(claimed["generation"].as_u64().unwrap() > generation);
    old.until(&["show", ISSUE], |r| {
        r["card"]["holder"]["node_id"] == successor["node_id"]
    });
    let stale = generation.to_string();
    for node in [&*old, &*next] {
        assert_eq!(
            node.run(
                &["update", ISSUE, "--note", "stale", "--generation", &stale],
                1
            )["result"],
            "denied"
        );
        assert_eq!(
            node.run(&["release", ISSUE, "--generation", &stale], 1)["result"],
            "denied"
        );
    }

    old.stop();
    next.run(&["update", ISSUE, "--pr", "47"], 0);
    old.start();
    old.online();
    for node in [&*next, &*old] {
        let board = node.until(&["board"], |b| b["cards"][0]["status"] == "review");
        assert_eq!(board["cards"].as_array().unwrap().len(), 1);
        let card = &board["cards"][0];
        assert_eq!(card["id"], grant["card"]);
        assert_eq!(card["pr"], 47);
        assert_eq!(card["generation"], claimed["generation"]);
        assert_eq!(card["holder"]["node_id"], successor["node_id"]);
        assert_eq!(card["holder"]["session"], successor["session"]);
    }
    next.run(&["verify", ISSUE], 0);
}

#[test]
fn partitioned_pr_claims_on_different_issues_block_both_sessions_until_release() {
    let (mut left, mut right) = pair();
    let claim_pr = |node: &mut Node, issue: u64| {
        node.start();
        node.until(&["status"], |s| s["ok"] == true);
        let state = json!({"kind":"pr","issue":issue,"assignee":"none","state":"open"});
        let grant = node.run(
            &[
                "claim",
                "Acme/Sample#34",
                "--github-state",
                &state.to_string(),
            ],
            0,
        );
        assert_eq!(grant["card"], format!("gh:acme/sample#{issue}"));
        assert_eq!(grant["conflict"], false);
    };
    claim_pr(&mut left, 12);
    left.stop();
    claim_pr(&mut right, 13);
    left.start();
    let other = "acme/sample#13";
    for (node, issue) in [(&left, ISSUE), (&right, other)] {
        let board = node.until(&["board"], |r| {
            r["cards"].as_array().is_some_and(|cards| cards.len() == 2)
        });
        for card in board["cards"].as_array().unwrap() {
            assert_eq!(card["conflict"], true);
        }
        let inbox = node.run(&["inbox"], 0);
        assert_eq!(inbox["cards"][0]["mine"], true);
        assert_eq!(inbox["cards"][0]["conflict"], true);
        let denied = node.run(&["verify", issue, "--generation", "1"], 1);
        assert_eq!(denied["result"], "denied");
        assert_eq!(denied["conflict"], true);
        assert_eq!(denied["coordinate_pr"], "gh:acme/sample#34");
    }
    // No GitHub connection in these isolated homes. Peers can still talk
    // across the real transport, but cannot ratify an unverified PR.
    let pr = "acme/sample#34";
    let query = ["coordinate", pr];
    let status = left.run(&query, 0);
    assert_eq!(status["reason"], "cannot_confirm_open_pr");
    left.run(
        &[
            "coordinate",
            pr,
            "--token",
            status["token"].as_str().unwrap(),
            "--message",
            "What is left on #13?",
        ],
        0,
    );
    let seen = right.until(&query, |r| {
        r["history"][0]["message"] == "What is left on #13?"
    });
    // The CLI already claimed this issue. Identify its conversation explicitly
    // when opening a new MCP connection under the same Codex host.
    let owner = right.run(&["status"], 0)["session"].clone();
    let mut mcp = Mcp::start(&right, Some(owner["session"].as_str().unwrap()));
    mcp.rpc("initialize",json!({"clientInfo":{"name":"test","version":"1"},"capabilities":{},"protocolVersion":"2025-06-18"}));
    mcp.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    assert_eq!(
        mcp.call("whoami", json!({}))["session"]["run_id"],
        owner["run_id"]
    );
    let reply = mcp.call(
        "task_coordinate",
        json!({"card":pr,"token":seen["token"],"message":"Still investigating."}),
    );
    assert_eq!(reply["result"], "wait");
    left.until(&query, |r| {
        r["history"][1]["message"] == "Still investigating."
    });
    assert_eq!(left.run(&["verify", ISSUE], 1)["conflict"], true);
    right.run(&["release", other, "--generation", "1"], 0);
    for node in [&left, &right] {
        node.until(&["show", other], |r| r["card"]["holder"].is_null());
        assert_eq!(node.run(&["show", ISSUE], 0)["card"]["conflict"], false);
    }
    left.run(&["verify", ISSUE, "--generation", "1"], 0);
}
