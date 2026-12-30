use super::*;
use tempfile::TempDir;

mod coordination;

fn sandbox() -> Result<(App, TempDir)> {
    sandbox_node("one")
}

fn sandbox_node(node: &str) -> Result<(App, TempDir)> {
    let home = tempfile::tempdir()?;
    let mut settings = config::load(home.path())?;
    settings["discovery"] = json!(false);
    settings["port"] = json!(0);
    settings["name"] = json!("Desk");
    settings["node_id"] = json!(node);
    let store = Store::open(&home.path().join("state.sqlite"), node)?;
    let net = config::network(home.path(), &settings)?;
    let shared = Arc::new(Shared(Mutex::new(State {
        store,
        card_version: None,
        observed: HashMap::new(),
        snapshot_reads: 0,
        settings,
        sessions: Sessions::default(),
        ballots: Ballots::default(),
        remote: HashMap::new(),
        announced: HashMap::new(),
        last_reply: HashMap::new(),
        paused: false,
        errors: HashMap::new(),
    })));
    let network = RwLock::new(Arc::new(Network::start(net, shared.clone())?));
    Ok((
        App {
            ancestry: sessions::McpAncestry::default(),
            github: github::Account::open(home.path()),
            home: home.path().to_owned(),
            shared,
            network: Arc::new(network),
            stop_reads: Arc::default(),
            refresh_lock: Mutex::new(()),
        },
        home,
    ))
}

#[test]
fn local_settings_keep_peers_and_the_running_network() -> Result<()> {
    let (app, dir) = sandbox()?;
    let original = app.net();
    let remote = vec![json!({"node_id":"two","session":"live"})];
    app.shared
        .lock()
        .remote
        .insert("two".into(), remote.clone());
    app.shared.lock().paused = true;
    original.set_paused(true);
    app.configure(&json!({"language":"ja","notify_waiting":true}))?;
    assert!(Arc::ptr_eq(&original, &app.net()));
    assert_eq!(app.shared.lock().remote["two"], remote);
    assert_eq!(app.shared.lock().settings["language"], "ja");
    assert_eq!(config::read(dir.path())?["notify_waiting"], true);
    assert!(app.shared.lock().paused);

    app.configure(&json!({"name":"New name"}))?;
    assert!(!Arc::ptr_eq(&original, &app.net()));
    assert!(app.shared.lock().remote.is_empty());
    assert!(app.shared.lock().paused);
    Ok(())
}

#[test]
fn conflict_notifications_follow_a_conversation_bound_after_sync() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let id = "gh:org/repo#2";
    let mut other = Store::open(std::path::Path::new(":memory:"), "other")?;
    let mut winner = actor("winner");
    winner["node_id"] = json!("other");
    let first = other.stamp();
    other.append(
        id,
        json!({
            "op":"claim", "base":0, "stamp":first, "holder":winner, "fields":{"kind":"issue"}
        }),
    )?;
    let provisional = actor("local-run");
    let mut bound = provisional.clone();
    bound["session"] = json!("conversation");
    {
        let mut s = app.shared.lock();
        s.store.observe(&first);
        let second = s.store.stamp();
        s.store.append(id, json!({
            "op":"claim", "base":0, "stamp":second, "holder":provisional, "fields":{"kind":"issue"}
        }))?;
        let delta = other.delta(&s.store.summary()?)?;
        s.store.apply(delta)?;
        assert!(peglane_core::in_conflict(&s.lookup(id)?, &provisional));
        assert_eq!(s.store.rebind_candidates(&bound)?.len(), 1);
        s.observe_run(&bound)?;
        assert!(s.store.rebind_candidates(&bound)?.is_empty());
        let cursor = s.store.summary()?;
        s.observe_run(&bound)?;
        assert_eq!(s.store.summary()?, cursor);
        assert!(peglane_core::verify(&s.lookup(id)?, &winner, Some(1)));
    }
    for event in ["SessionStart", "UserPromptSubmit"] {
        let hook = json!({"event":event});
        assert_eq!(app.snapshot("hook", &hook, &bound)?["conflict"], true);
        assert_eq!(
            app.snapshot("hook", &hook, &provisional)?["conflict"],
            false
        );
    }
    let inbox = app.snapshot("inbox", &json!({}), &bound)?;
    assert_eq!(inbox["cards"][0]["id"], id);
    assert_eq!(inbox["cards"][0]["mine"], false);
    Ok(())
}

#[test]
fn status_reports_the_lock_wait_before_the_session_can_be_resolved() -> Result<()> {
    use StatusStage::*;

    let (app, _dir) = sandbox()?;
    let (tx, rx) = std::sync::mpsc::sync_channel(32);
    thread::scope(|scope| -> Result<()> {
        let held = app.shared.lock();
        let request = scope.spawn(|| {
            let trace = StatusTrace::start(&json!("whoami"), Some(&tx));
            app.dispatch_traced(
                std::process::id(),
                "whoami",
                json!({"clientInfo":{"name":"codex"}}),
                &trace,
            )
        });
        for expected in [
            Received,
            CheckingCaller,
            CallerChecked,
            ResolvingSession,
            WaitingForState,
        ] {
            assert_eq!(rx.recv_timeout(Duration::from_secs(10))?.2, expected);
        }
        assert!(rx.try_recv().is_err());
        drop(held);
        assert_eq!(request.join().unwrap()?["ok"], true);
        assert_eq!(
            rx.try_iter().map(|event| event.2).collect::<Vec<_>>(),
            [
                StateLocked,
                SessionResolved,
                ObservingRun,
                RunObserved,
                ReadingPeers,
                WaitingForSnapshot,
                SnapshotLocked
            ]
        );
        Ok(())
    })
}

#[test]
fn busy_state_never_reports_an_empty_board_or_available_claim() -> Result<()> {
    let (app, _dir) = sandbox()?;
    thread::scope(|scope| -> Result<()> {
        let _held = app.shared.lock();
        let (tx, rx) = std::sync::mpsc::channel();
        let methods = ["whoami", "board_list", "inbox", "task_verify"];
        for method in methods {
            let app = &app;
            let tx = tx.clone();
            scope.spawn(move || {
                let result = app.dispatch(std::process::id(), method, json!({"card":"org/repo#1"}));
                let _ = tx.send(result);
            });
        }
        for _ in methods {
            let error = rx.recv_timeout(Duration::from_secs(15))?.unwrap_err();
            assert!(
                error.to_string().contains("Ownership is unknown"),
                "{error}"
            );
        }
        Ok(())
    })?;
    assert_eq!(
        app.dispatch(std::process::id(), "whoami", json!({}))?["ok"],
        true
    );
    Ok(())
}

#[test]
fn periodic_process_check_allows_status_board_and_verification() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let mut owner = actor("owner");
    owner["pid"] = json!(std::process::id());
    owner["started"] = json!(1);
    let issue = json!({"card":"org/repo#1","github_state":authored(1)});
    let claim = app.claim(&issue, &owner, false)?;
    app.shared.lock().sessions.restore(&owner);
    let mut resumed = owner.clone();
    resumed["session"] = json!("resumed");
    app.refresh_sessions(&mut |pids, kind| {
        assert!(
            app.shared.0.try_lock().is_ok(),
            "periodic check holds state"
        );
        assert_eq!(
            app.snapshot("whoami", &json!({}), &owner).unwrap()["ok"],
            true
        );
        let board = app.snapshot("board_list", &json!({}), &owner).unwrap();
        assert_eq!(board["cards"][0]["holder"]["session"], "owner");
        let args = json!({"card":claim["card"], "generation":claim["generation"]});
        assert_eq!(
            app.task("task_verify", &args, &owner, false).unwrap()["ok"],
            true
        );
        let mut s = app.shared.lock();
        s.sessions.remove("owner");
        s.sessions.restore(&resumed);
        drop(s);
        sessions::inspect_without_agent(pids, kind)
    });
    assert_eq!(app.shared.lock().sessions.list(), [resumed.clone()]);
    app.refresh_sessions(&mut |_, _| None);
    assert_eq!(app.shared.lock().sessions.list(), [resumed]);
    Ok(())
}

#[test]
fn github_credentials_are_desktop_only_and_optional() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let pid = std::process::id();
    for method in ["github_connect", "github_disconnect", "refresh"] {
        let error = app.dispatch(pid, method, json!({})).unwrap_err();
        assert!(error.to_string().contains("requires the Peglane desktop"));
    }
    let snapshot = app.snapshot("snapshot", &json!({}), &Value::Null)?;
    assert!(snapshot["github"]["login"].is_null());
    assert!(
        app.snapshot("board_list", &json!({}), &actor("test"))?
            .get("github")
            .is_none()
    );
    assert!(app.github.with_client(|_| Ok(())).is_err());
    Ok(())
}

#[test]
fn repeated_mcp_calls_refresh_the_caller_and_parents_in_one_probe() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let pid = std::process::id();
    let request = |thread: &str, probe: &mut sessions::ProcessProbe<'_>| {
        app.dispatch_with_probes(
            pid,
            "whoami",
            json!({"clientInfo":{"name":"codex"}, "thread_id":thread}),
            &StatusTrace::default(),
            probe,
            |_| sessions::Worktree::default(),
        )
    };
    let first = request("first", &mut sessions::inspect_without_agent)?;
    let mut batches = Vec::new();
    let second = request("second", &mut |pids, kind| {
        assert!(app.shared.0.try_lock().is_ok());
        batches.push(pids.to_vec());
        sessions::inspect_without_agent(pids, kind)
    })?;
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0][0].as_u32(), pid);
    assert!(batches[0].len() >= 2);
    assert_eq!(first["session"]["provider"], "codex");
    assert_eq!(first["session"]["session"], "first");
    assert_eq!(second["session"]["session"], "second");
    assert_ne!(first["session"]["run_id"], second["session"]["run_id"]);
    Ok(())
}

#[test]
fn delayed_caller_lookup_allows_board_reads_and_votes() -> Result<()> {
    use std::sync::mpsc;
    let (app, _dir) = sandbox()?;
    let app = &app;
    let (started, waiting) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    thread::scope(|scope| -> Result<()> {
        let slow = scope.spawn(move || {
            app.dispatch_with_probes(
                std::process::id(),
                "whoami",
                json!({}),
                &StatusTrace::default(),
                &mut |_, _| {
                    started.send(()).unwrap();
                    resume.recv_timeout(Duration::from_secs(30)).unwrap();
                    None
                },
                |_| unreachable!(),
            )
        });
        waiting.recv_timeout(Duration::from_secs(10))?;
        if app.shared.0.try_lock().is_err() {
            release.send(())?;
            bail!("caller lookup holds the board lock");
        }
        let board = app.snapshot("board_list", &json!({}), &actor("other"))?;
        assert_eq!(board["cards"], json!([]));
        let vote = app.shared.vote(json!({"card":"gh:org/repo#1","base":0,
            "holder":actor("other"),"stamp":{"millis":1,"counter":0,"node":"other"}}))?;
        assert_eq!(vote["ok"], true);
        release.send(())?;
        assert_eq!(slow.join().unwrap()?["ok"], true);
        Ok(())
    })
}

#[test]
fn an_end_delayed_during_identification_does_not_end_the_next_run() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let pid = std::process::id();
    // A hook from a manually started agent has no PEGLANE_RUN.
    let hook = |event| json!({"provider":"codex","event":event,"session_id":"chat"});
    app.dispatch(pid, "hook", hook("SessionStart"))?;
    let mut resumed = None;
    app.dispatch_with_probes(
        pid,
        "hook",
        hook("SessionEnd"),
        &StatusTrace::default(),
        &mut |pids, kind| {
            if resumed.is_none() {
                assert!(app.shared.0.try_lock().is_ok());
                app.dispatch(pid, "hook", hook("SessionEnd")).unwrap();
                app.dispatch(pid, "hook", hook("SessionStart")).unwrap();
                resumed = Some(app.shared.lock().sessions.list());
            }
            sessions::inspect_without_agent(pids, kind)
        },
        |_| unreachable!(),
    )?;
    let resumed = resumed.unwrap();
    assert_eq!(resumed.len(), 1);
    assert_eq!(app.shared.lock().sessions.list(), resumed);
    Ok(())
}

#[test]
fn failed_or_stale_occupancy_checks_cannot_displace_a_session() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let pid = std::process::id();
    let mut owner = actor("old");
    owner["session"] = json!("chat");
    owner["pid"] = json!(pid);
    owner["started"] = json!(1);
    app.shared.lock().sessions.restore(&owner);
    for replace in [false, true] {
        let mut probes = 0;
        let reply = app.dispatch_with_probes(
            pid,
            "hook",
            json!({"event":"SessionStart", "session_id":"chat", "provider":"codex"}),
            &StatusTrace::default(),
            &mut |pids, kind| {
                probes += 1;
                if probes == 1 {
                    // Resolve the caller from its provider hint.
                    return None;
                }
                let mut state = app.shared.0.try_lock().expect("occupancy probe under lock");
                if !replace {
                    return None;
                }
                // The PID was recycled, but the other conversation already resumed.
                state.sessions.remove("old");
                owner["run_id"] = json!("new");
                state.sessions.restore(&owner);
                drop(state);
                sessions::inspect_without_agent(pids, kind)
            },
            |_| unreachable!(),
        );
        assert_eq!(probes, 2);
        assert!(
            reply
                .unwrap_err()
                .to_string()
                .contains("active in another process")
        );
        assert_eq!(
            app.shared.lock().sessions.list(),
            std::slice::from_ref(&owner)
        );
    }
    Ok(())
}

fn wait_for_stop_reads(app: &App, remaining: usize) {
    let reads = &app.stop_reads;
    let (queue, _) = reads
        .finished
        .wait_timeout_while(
            reads.queue.lock().unwrap(),
            Duration::from_secs(10),
            |queue| queue.workers > remaining,
        )
        .unwrap();
    assert_eq!(queue.workers, remaining);
    assert!(queue.pending.is_empty());
}

fn while_git_waits(app: &App, hook: Value, check: impl FnOnce() -> Result<()>) -> Result<()> {
    use std::sync::mpsc;
    let pid = std::process::id();
    let (started, waiting) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let stop = hook["event"] == "Stop";
    let (respond, response) = mpsc::channel();
    thread::scope(|scope| -> Result<()> {
        scope.spawn(move || {
            let reply = app.dispatch_with_probes(
                pid,
                "hook",
                hook,
                &StatusTrace::default(),
                &mut sessions::inspect_without_agent,
                move |_| {
                    started.send(()).unwrap();
                    resume
                        .recv_timeout(Duration::from_secs(30))
                        .expect("board and hooks should finish before Git is released");
                    sessions::Worktree {
                        repo: Some("sample/old".into()),
                        branch: "old".into(),
                    }
                },
            );
            let _ = respond.send(reply);
        });
        let timeout = Duration::from_secs(10);
        waiting.recv_timeout(timeout)?;
        // Stop must reply while the simulated Git command is still blocked.
        let early = stop.then(|| response.recv_timeout(timeout));
        check()?;
        release.send(())?;
        if let Some(reply) = early {
            let reply = reply.context("Stop did not reply while Git was blocked")??;
            assert_eq!(reply, json!({"ok":true,"requests":[]}));
        } else {
            assert_eq!(response.recv_timeout(timeout)??["ok"], true);
        }
        wait_for_stop_reads(app, 0);
        Ok(())
    })
}

#[test]
fn delayed_stop_allows_board_reads_and_preserves_the_newer_branch() -> Result<()> {
    let (app, dir) = sandbox()?;
    let pid = std::process::id();
    let stop = json!({"session_id":"chat","event":"Stop","cwd":dir.path()});
    while_git_waits(&app, stop.clone(), || {
        let board = app.snapshot("board_list", &json!({}), &actor("other"))?;
        assert_eq!(board["cards"], json!([]));
        assert_eq!(app.shared.lock().sessions.list()[0]["state"], "waiting");
        let status = app.dispatch(
            pid,
            "whoami",
            json!({"thread_id":"chat", "cwd":dir.path().join("other")}),
        )?;
        assert_eq!(status["session"]["cwd"], json!(dir.path()));
        app.dispatch_with_probes(
            pid,
            "hook",
            stop.clone(),
            &StatusTrace::default(),
            &mut sessions::inspect_without_agent,
            |_| sessions::Worktree {
                repo: Some("sample/new".into()),
                branch: "new".into(),
            },
        )?;
        wait_for_stop_reads(&app, 1);
        app.dispatch_with_probes(
            pid,
            "hook",
            json!({"session_id":"chat","event":"UserPromptSubmit","cwd":dir.path()}),
            &StatusTrace::default(),
            &mut sessions::inspect_without_agent,
            |_| panic!("unchanged worktree should be reused"),
        )?;
        Ok(())
    })?;
    let live = app.shared.lock().sessions.list();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0]["repo"], "sample/new");
    assert_eq!(live[0]["branch"], "new");
    assert_eq!(live[0]["state"], "active");
    Ok(())
}

#[test]
fn stop_reads_only_the_latest_queued_worktree_per_run() -> Result<()> {
    check_queued_stop_reads(false)
}

#[test]
fn ended_session_skips_queued_stop_reads() -> Result<()> {
    check_queued_stop_reads(true)
}

fn check_queued_stop_reads(end_session: bool) -> Result<()> {
    use std::sync::mpsc;
    let (app, dir) = sandbox()?;
    let stop = json!({"session_id":"chat","event":"Stop","cwd":dir.path()});
    let mut releases = Vec::new();
    let (read, observed) = mpsc::channel();
    let mut branches = Vec::new();
    for branch in ["first", "second", "obsolete", "latest"] {
        let (release, resume) = mpsc::channel();
        let blocked = releases.len() < 2;
        if blocked {
            releases.push(release);
        }
        let read = read.clone();
        app.dispatch_with_probes(
            std::process::id(),
            "hook",
            stop.clone(),
            &StatusTrace::default(),
            &mut sessions::inspect_without_agent,
            move |_| {
                read.send(branch).unwrap();
                if blocked {
                    resume.recv_timeout(Duration::from_secs(30)).unwrap();
                }
                sessions::Worktree {
                    repo: None,
                    branch: branch.into(),
                }
            },
        )?;
        if blocked {
            branches.push(observed.recv_timeout(Duration::from_secs(30))?);
        }
    }
    if end_session {
        app.dispatch(
            std::process::id(),
            "hook",
            json!({"session_id":"chat","event":"SessionEnd"}),
        )?;
    }
    for release in releases {
        release.send(())?;
    }
    wait_for_stop_reads(&app, 0);
    branches.extend(observed.try_iter());
    branches.sort_unstable();
    if end_session {
        assert_eq!(branches, ["first", "second"]);
        assert!(app.shared.lock().sessions.list().is_empty());
    } else {
        assert_eq!(branches, ["first", "latest", "second"]);
        assert_eq!(app.shared.lock().sessions.list()[0]["branch"], "latest");
    }
    Ok(())
}

#[test]
fn hook_sync_tracks_session_changes_and_skips_unchanged_worktrees() -> Result<()> {
    let (app, dir) = sandbox()?;
    let run = |event: &str, branch: &'static str| -> Result<_> {
        let hook = json!({"session_id":"chat", "event":event, "cwd":dir.path()});
        app.dispatch_with_probes(
            std::process::id(),
            "hook",
            hook,
            &StatusTrace::default(),
            &mut sessions::inspect_without_agent,
            move |_| sessions::Worktree {
                repo: Some("sample/repo".into()),
                branch: branch.into(),
            },
        )?;
        wait_for_stop_reads(&app, 0);
        Ok(app.shared.lock().sync_revision())
    };
    let initial = app.shared.lock().sync_revision();
    let started = run("SessionStart", "main")?;
    assert_ne!(initial, started);
    assert_eq!(started, run("UserPromptSubmit", "main")?);
    let stop = run("Stop", "main")?;
    assert_ne!(stop, started);
    assert_eq!(stop, run("Stop", "main")?);
    let changed = run("Stop", "feature")?;
    assert_ne!(changed, stop);
    assert_ne!(changed, run("SessionEnd", "feature")?);
    Ok(())
}

#[test]
fn mcp_keeps_the_hook_worktree_across_prompts_and_stops() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (app, _dir) = sandbox()?;
    let reads = Arc::new(AtomicUsize::new(0));
    let call = |method: &str, event: &str, cwd: &str| -> Result<Value> {
        let mcp = method != "hook";
        let mut params = json!({"provider":"codex", "session_id":"chat", "thread_id":"chat",
            "event":event, "cwd":cwd});
        if mcp {
            params["clientInfo"] = json!({"name":"codex"});
        }
        let reads = reads.clone();
        let reply = app.dispatch_with_probes(
            std::process::id(),
            method,
            params,
            &StatusTrace::default(),
            &mut sessions::inspect_without_agent,
            move |path| {
                if mcp {
                    reads.fetch_add(1, Ordering::Relaxed);
                }
                sessions::Worktree {
                    repo: Some("org/repo".into()),
                    branch: path.to_string_lossy().into_owned(),
                }
            },
        )?;
        wait_for_stop_reads(&app, 0);
        Ok(reply)
    };
    // Without a hook the bridge still supplies the working directory.
    let status = call("whoami", "", "worktree")?;
    assert_eq!(status["session"]["branch"], "worktree");
    reads.store(0, Ordering::Relaxed);
    // Even an unchanged folder makes the hook authoritative for this run.
    call("hook", "SessionStart", "worktree")?;
    call("inbox", "", "original")?;
    for _ in 0..5 {
        call("hook", "UserPromptSubmit", "worktree")?;
        let before = app.shared.lock().sync_revision();
        for _ in 0..3 {
            call("inbox", "", "original")?;
        }
        assert_eq!(app.shared.lock().sync_revision(), before);
        call("hook", "Stop", "worktree")?;
    }
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    call("hook", "UserPromptSubmit", "moved")?;
    let status = call("whoami", "", "original")?;
    assert_eq!(status["session"]["cwd"], "moved");
    assert_eq!(status["session"]["branch"], "moved");
    Ok(())
}

#[test]
fn delayed_worktree_cannot_restore_an_ended_session() -> Result<()> {
    for event in ["SessionStart", "Stop"] {
        let (app, dir) = sandbox()?;
        let hook = json!({"session_id":"chat","event":event,"cwd":dir.path()});
        while_git_waits(&app, hook, || {
            let end = json!({"session_id":"chat","event":"SessionEnd"});
            app.dispatch(std::process::id(), "hook", end)?;
            Ok(())
        })?;
        assert!(app.shared.lock().sessions.list().is_empty());
    }
    Ok(())
}

#[test]
fn delayed_worktree_cannot_overwrite_a_failed_lookup_in_a_new_folder() -> Result<()> {
    for event in ["SessionStart", "Stop"] {
        let (app, dir) = sandbox()?;
        let hook = json!({"session_id":"chat","event":event,"cwd":dir.path()});
        let missing = dir.path().join("missing");
        while_git_waits(&app, hook, || {
            let stop = json!({"session_id":"chat","event":"Stop","cwd":missing});
            app.dispatch(std::process::id(), "hook", stop)?;
            // Finish the failed lookup before releasing the old successful read.
            wait_for_stop_reads(&app, usize::from(event == "Stop"));
            Ok(())
        })?;
        let live = app.shared.lock().sessions.list();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0]["cwd"], json!(missing));
        assert_eq!(live[0]["state"], "waiting");
        assert_eq!(live[0]["branch"], "");
        assert!(live[0]["repo"].is_null());
    }
    Ok(())
}

fn actor(session: &str) -> Value {
    json!({"node":"Desk","node_id":"one","os":"windows","session":session,"provider":"codex",
        "run_id":session,"cwd":"C:/sample","state":"active","since":now()})
}

fn authored(number: u64) -> Value {
    json!({"repo":"Org/Repo", "number":number, "kind":"issue", "title":format!("Task {number}"),
        "state":"open", "assignee":"none", "assignees":[], "branch":false, "pr":null})
}

fn board(app: &App) -> Result<Vec<Value>> {
    let snapshot = app.snapshot("snapshot", &json!({}), &Value::Null)?;
    Ok(serde_json::from_value(snapshot["cards"].clone())?)
}

#[test]
fn desktop_snapshot_skips_unchanged_cards_at_any_board_size() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let mut previous = 0;
    let mut unchanged_size = None;
    for count in [0, 1_000, 5_000] {
        let mut state = app.shared.lock();
        let events = (previous + 1..=count).map(|i| {
            let fields = sync::github_fields("org/repo", i, &authored(i));
            (
                format!("gh:org/repo#{i}"),
                json!({"op":"github","fields":fields,"at":"2026-12-01T00:00:00.000000000+00:00"}),
            )
        });
        state.store.append_many(events)?;
        drop(state);
        let reads = app.shared.lock().snapshot_reads;
        let full = app.snapshot("snapshot", &json!({}), &Value::Null)?;
        assert_eq!(app.shared.lock().snapshot_reads, reads + 1);
        assert_eq!(full["cards"].as_array().unwrap().len(), count as usize);
        let at = format!("2026-12-01T00:00:00.{count:09}Z");
        app.shared.lock().store.append(
            "sync:org/repo",
            json!({"op":"github","fields":{"kind":"sync","last_sync":at},"at":at}),
        )?;
        let params = json!({"cards_version":full["cards_version"]});
        let unchanged = app.snapshot("snapshot", &params, &Value::Null)?;
        assert_eq!(app.shared.lock().snapshot_reads, reads + 1);
        assert!(unchanged.get("cards").is_none());
        assert!(full["cards_version"].is_string());
        assert_eq!(unchanged["cards_version"], full["cards_version"]);
        let size = |result| -> Result<usize> {
            Ok(serde_json::to_vec(&json!({"jsonrpc":"2.0","id":1,"result":result}))?.len() + 1)
        };
        let bytes = size(unchanged)?;
        let full_bytes = size(full)?;
        assert_eq!(bytes, *unchanged_size.get_or_insert(bytes));
        assert!(bytes < full_bytes);
        println!(
            "{count} cards: {full_bytes} bytes / 1 read full, {bytes} bytes / 0 reads unchanged"
        );
        previous = count;
    }
    Ok(())
}

#[test]
fn desktop_snapshot_invalidates_when_only_the_created_account_changes() -> Result<()> {
    let (app, _home) = sandbox()?;
    app.refresh_created(|| Ok(("alice".into(), vec![authored(1)])))?;
    let poll = |args: Value| app.snapshot("snapshot", &args, &Value::Null);
    let first = poll(json!({}))?;
    assert_eq!(first["cards"][0]["number"], 1);
    app.refresh_created(|| Ok(("bob".into(), Vec::new())))?;
    let changed = poll(json!({"cards_version": first["cards_version"]}))?;
    assert_eq!(changed["cards"], json!([]));
    assert_ne!(changed["cards_version"], first["cards_version"]);
    assert_eq!(app.shared.lock().snapshot_reads, 2);
    Ok(())
}

#[test]
fn desktop_snapshot_versions_are_local_to_the_daemon_and_unfiltered_board() -> Result<()> {
    let (app, _home) = sandbox()?;
    let poll = |p: Value| app.snapshot("snapshot", &p, &Value::Null);
    let initial = poll(json!({}))?;
    let params = json!({"cards_version":initial["cards_version"]});
    assert_eq!(poll(json!({}))?["cards"], json!([]));
    assert_eq!(poll(json!({"cards_version":"stale"}))?["cards"], json!([]));
    let (restart, _new_home) = sandbox()?;
    let first = restart.snapshot("snapshot", &params, &Value::Null)?;
    assert_eq!(first["cards"], json!([]));
    assert_ne!(initial["cards_version"], first["cards_version"]);

    let mut other = Store::open(std::path::Path::new(":memory:"), "two")?;
    other.append(
        "R1",
        json!({"op":"create","fields":{"kind":"request","title":"Remote"}}),
    )?;
    app.shared.lock().store.apply(other.delta(&json!({}))?)?;
    let remote = poll(params)?;
    assert_eq!(remote["cards"][0]["title"], "Remote");
    let params = json!({"cards_version":remote["cards_version"]});
    let filtered = poll(json!({"cards_version":remote["cards_version"],"column":"done"}))?;
    assert_eq!(filtered["cards"], json!([]));
    assert!(filtered.get("cards_version").is_none());
    let board = app.snapshot("board_list", &params, &actor("one"))?;
    assert_eq!(board["cards"][0]["id"], "R1");
    assert!(board.get("cards_version").is_none());
    {
        let mut state = app.shared.lock();
        state.settings["notify_waiting"] = json!(true);
        state.paused = true;
        state
            .errors
            .insert("sessions".into(), "test warning".into());
    }
    let meta = poll(params.clone())?;
    assert!(meta.get("cards").is_none());
    assert_eq!(meta["paused"], true);
    assert_eq!(meta["settings"]["notify_waiting"], true);
    assert_eq!(meta["warnings"][0], "test warning");
    app.shared
        .lock()
        .store
        .append("R1", json!({"op":"patch","fields":{"title":"Local"}}))?;
    let changed = poll(params)?;
    assert_eq!(changed["cards"][0]["title"], "Local");
    assert_ne!(changed["cards_version"], remote["cards_version"]);
    Ok(())
}

impl State {
    fn desktop_at(&mut self, p: &Value, peers: &[Peer], now: DateTime<Utc>) -> Result<Value> {
        let (result, version) = self
            .prepare_board("snapshot", p, &Value::Null, peers, now)?
            .read(None)?;
        if let Some(version) = version {
            self.remember(version);
        }
        Ok(result)
    }
}

#[test]
fn desktop_snapshot_expires_done_cards_only_after_thirty_days() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let mut state = app.shared.lock();
    let done = "2026-01-01T00:00:00Z".parse::<DateTime<Utc>>()?;
    state.store.append(
        "R1",
        json!({"op":"create","at":done.to_rfc3339(),
        "fields":{"kind":"request","status":"done"}}),
    )?;
    let mut poll = |p: &Value, at| state.desktop_at(p, &[], at);
    let first = poll(&json!({}), done)?;
    assert_eq!(first["cards"][0]["status"], "done");
    let params = json!({"cards_version":first["cards_version"]});
    let boundary = done + chrono::Duration::days(30);
    assert!(poll(&params, boundary)?.get("cards").is_none());
    let later = poll(&params, boundary + chrono::Duration::nanoseconds(1))?;
    assert_eq!(later["cards"], json!([]));
    let rewind = poll(&json!({"cards_version":later["cards_version"]}), done)?;
    assert_eq!(rewind["cards"], first["cards"]);
    Ok(())
}

#[test]
fn desktop_snapshot_keeps_cards_when_an_unassigned_session_changes() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let p = json!({"card":"org/repo#1","github_state":authored(1)});
    let claim = app.claim(&p, &actor("owner"), false)?;
    assert_eq!(claim["result"], "granted");
    session_hook(&app, "SessionStart", "unassigned")?;
    let poll = |p: &Value| app.snapshot("snapshot", p, &Value::Null);
    let first = poll(&json!({}))?;
    let request = json!({"cards_version":first["cards_version"]});
    let reads = app.shared.lock().snapshot_reads;
    for (event, expected) in [("Stop", "waiting"), ("UserPromptSubmit", "active")] {
        session_hook(&app, event, "unassigned")?;
        let response = poll(&request)?;
        assert_eq!(response["sessions"][0]["state"], expected);
        assert_eq!(response["cards_version"], first["cards_version"]);
        assert!(response.get("cards").is_none());
        assert_eq!(app.shared.lock().snapshot_reads, reads);
    }
    Ok(())
}

#[test]
fn compact_snapshots_send_counts_and_keep_details_in_task_get() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let id = "R1";
    let owner = actor("owner");
    let p = json!({"card":id});
    let at = now();
    let body = "long text".repeat(1500);
    app.shared.lock().store.append(
        id,
        json!({"op":"create", "at":at,
        "fields":{"kind":"request","title":"Review","body":body}}),
    )?;
    let read = |params: Value| app.snapshot("snapshot", &params, &Value::Null);
    let full = read(json!({}))?;
    let compact = read(json!({"compact":true,"cards_version":full["cards_version"]}))?;
    let summary = &compact["cards"][0];
    assert!(summary.get("body").is_none());
    assert!(summary.get("thread").is_none());
    assert_eq!(summary["thread_count"], 0);
    let mut expected = full["cards"][0].clone();
    assert_eq!(
        expected.as_object_mut().unwrap().remove("body"),
        Some(json!(body))
    );
    expected.as_object_mut().unwrap().remove("thread");
    expected["thread_count"] = json!(0);
    assert_eq!(*summary, expected);
    let args = json!({"compact":true,"cards_version":compact["cards_version"]});
    assert!(read(args.clone())?.get("cards").is_none());
    let update = json!({"op":"comment","at":at,"note":"a long note ".repeat(2000)});
    app.shared.lock().store.append(id, update)?;
    let changed = read(args)?;
    assert_eq!(changed["cards"][0]["thread_count"], 1);
    assert_eq!(
        serde_json::to_vec(&changed["cards"])?.len(),
        serde_json::to_vec(&compact["cards"])?.len()
    );
    let detail = app.task("task_get", &p, &owner, true)?;
    assert_eq!(detail["card"]["body"], body);
    assert_eq!(detail["card"]["thread"].as_array().unwrap().len(), 1);
    let legacy = read(json!({"cards_version":changed["cards_version"]}))?;
    assert_eq!(legacy["cards"][0]["thread"], detail["card"]["thread"]);
    assert!(legacy["cards"][0].get("thread_count").is_none());
    Ok(())
}

#[test]
fn desktop_snapshot_tracks_local_sessions_and_online_peers_without_card_writes() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let local = actor("local");
    let mut remote = actor("remote");
    remote["node_id"] = json!("two");
    for (n, holder) in [(1, &local), (2, &remote)] {
        let p = json!({"card":format!("org/repo#{n}"),"github_state":authored(n)});
        assert_eq!(app.claim(&p, holder, false)?["result"], "granted");
    }
    let mut state = app.shared.lock();
    let cursor = state.store.summary()?;
    let mut request = json!({});
    let mut poll = |state: &mut State, online| -> Result<Value> {
        let peer = Peer {
            node_id: "two".into(),
            name: "Other".into(),
            emoji: String::new(),
            address: String::new(),
            online,
        };
        let response = state.desktop_at(&request, &[peer], Utc::now())?;
        request["cards_version"] = response["cards_version"].clone();
        Ok(response)
    };
    let initial = poll(&mut state, false)?;
    assert_eq!(initial["cards"][0]["holder"]["state"], "interrupted");
    assert_eq!(initial["cards"][1]["holder"]["state"], "offline");
    state.sessions.restore(&local);
    assert_eq!(
        poll(&mut state, false)?["cards"][0]["holder"]["state"],
        "active"
    );
    assert_eq!(
        poll(&mut state, true)?["cards"][1]["holder"]["state"],
        "interrupted"
    );
    remote["state"] = json!("waiting");
    state.remote.insert("two".to_owned(), vec![remote]);
    let live = poll(&mut state, true)?;
    assert_eq!(live["sessions"][1]["state"], "waiting");
    assert_eq!(live["cards"][1]["holder"]["state"], "waiting");
    assert!(poll(&mut state, true)?.get("cards").is_none());
    let reads = state.snapshot_reads;
    let mut unrelated = actor("unassigned");
    unrelated["node_id"] = json!("two");
    state.remote.get_mut("two").unwrap().push(unrelated);
    for (field, value) in [("state", "waiting"), ("cwd", "new"), ("branch", "feature")] {
        state.remote.get_mut("two").unwrap()[1][field] = json!(value);
        let current = poll(&mut state, true)?;
        assert_eq!(current["sessions"][2][field], value);
        assert_eq!(current["cards_version"], live["cards_version"]);
        assert!(current.get("cards").is_none());
    }
    state.remote.get_mut("two").unwrap()[0]["cwd"] = json!("elsewhere");
    assert!(poll(&mut state, true)?.get("cards").is_none());
    assert_eq!(state.snapshot_reads, reads);
    for (field, value) in [
        ("state", "active"),
        ("display_name", "New name"),
        ("branch", "updated"),
        ("account", "new-account"),
        ("node", "Renamed"),
    ] {
        state.remote.get_mut("two").unwrap()[0][field] = json!(value);
        assert_eq!(poll(&mut state, true)?["cards"][1]["holder"][field], value);
    }
    state.remote.get_mut("two").unwrap().remove(0);
    assert_eq!(
        poll(&mut state, true)?["cards"][1]["holder"]["state"],
        "interrupted"
    );
    let offline = poll(&mut state, false)?;
    assert_eq!(offline["cards"][1]["holder"]["state"], "offline");
    assert_eq!(offline["sessions"], json!([local]));
    assert_eq!(state.store.summary()?, cursor);
    Ok(())
}

#[test]
fn pending_request_stays_with_creator_regardless_of_first_hook_order() -> Result<()> {
    for hook_first in [false, true] {
        let (app, _dir) = sandbox()?;
        let call = |method: &str, mut p: Value| {
            p["clientInfo"] = json!({"name":"claude-code"});
            app.dispatch(std::process::id(), method, p)
        };
        let hook = || {
            call(
                "hook",
                json!({
                    "provider":"claude-code", "event":"UserPromptSubmit", "session_id":"chat"
                }),
            )
        };
        let before = call("whoami", json!({}))?["session"].clone();
        assert_eq!(before["session"], before["run_id"]);
        if hook_first {
            hook()?;
        }
        let created = call("request_create", json!({"title":"Test"}))?;
        let card = json!({"card":created["card"]});
        let original = app.shared.lock().card(&card)?;
        if !hook_first {
            hook()?;
        }
        let after = call("whoami", json!({}))?["session"].clone();
        assert_eq!(after["run_id"], before["run_id"]);
        assert_eq!(after["session"], "chat");
        let current = call("task_get", card.clone())?["card"].clone();
        assert!(same(&current["creator"], &after));
        assert_eq!(current["approved"], false);
        assert_eq!(current["approval_hash"], original["approval_hash"]);
        assert!(app.task("task_get", &card, &before, false).is_err());
        let edit = json!({"card":created["card"], "body":"Revised"});
        assert!(
            app.task("task_update", &edit, &actor("other"), false)
                .is_err()
        );
        assert_eq!(call("task_update", edit)?["ok"], true);
        assert_eq!(call("task_get", card.clone())?["card"]["body"], "Revised");
        assert!(app.task("task_get", &card, &actor("other"), false).is_err());
    }
    Ok(())
}

#[test]
fn creator_rebind_is_scoped_to_the_provisional_run_and_survives_replay() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let creator = actor("run");
    let request = app.create(&json!({"title":"Test"}), &creator, false)?;
    let id = request["card"].as_str().unwrap();
    let hash = app.shared.lock().lookup(id)?["approval_hash"].clone();
    let params = json!({"card":id,"approval_hash":hash});
    app.task("approve", &params, &creator, true)?;
    assert_eq!(app.claim(&params, &actor("worker"), false)?["ok"], true);
    let mut bound = creator.clone();
    bound["session"] = json!("chat");
    let mut s = app.shared.lock();
    let original = s.lookup(id)?;
    for (key, value) in [
        ("node_id", "other"),
        ("provider", "claude-code"),
        ("run_id", "other"),
    ] {
        let mut different = bound.clone();
        different[key] = json!(value);
        s.observe_run(&different)?;
        assert_eq!(s.lookup(id)?, original);
        let action = json!({"op":"rebind_creator", "creator":different});
        assert_eq!(
            peglane_core::reduce(id, Some(original.clone()), &action).unwrap(),
            original
        );
    }
    s.observe_run(&bound)?;
    let mut expected = original;
    expected["creator"]["session"] = json!("chat");
    assert_eq!(s.lookup(id)?, expected);
    let mut events = s.store.delta(&json!({}))?;
    let mut remote = Store::open(std::path::Path::new(":memory:"), "remote")?;
    let rebind = events.as_array_mut().unwrap().pop().unwrap();
    assert_eq!(rebind["action"]["op"], "rebind_creator");
    remote.apply(json!([rebind]))?;
    remote.apply(events)?;
    remote.apply(json!([rebind]))?;
    assert_eq!(remote.get(id)?.unwrap(), expected);
    bound["session"] = json!("another");
    s.observe_run(&bound)?;
    assert_eq!(s.lookup(id)?, expected);
    Ok(())
}

#[test]
fn agent_folders_are_local_persistent_and_independent_of_group_setup() -> Result<()> {
    let (app, home) = sandbox()?;
    let private = home.path().join(".claude-private");
    let other = home.path().join(".codex-other");
    fs::create_dir(&private)?;
    fs::create_dir(&other)?;
    let select = json!({"provider":"claude-code","folder":private});
    let before = app.snapshot("snapshot", &json!({}), &Value::Null)?;
    for method in ["set_agent_folder", "setup", "install_skill"] {
        assert!(
            app.dispatch(std::process::id(), method, select.clone())
                .is_err()
        );
    }
    for invalid in [
        json!({"provider":"claude-code"}),
        json!({"provider":"other","folder":private}),
        json!({"provider":"codex","folder":"relative"}),
        json!({"provider":"codex","folder":home.path()}),
        json!({"provider":"codex","folder":home.path().join("settings.json")}),
        json!({"provider":"codex","folder":home.path().join("missing")}),
    ] {
        assert!(app.set_agent_folder(&invalid).is_err());
    }
    app.set_agent_folder(&select)?;
    app.set_agent_folder(&json!({"provider":"codex","folder":other}))?;
    let current = app.snapshot("snapshot", &json!({}), &Value::Null)?;
    assert_eq!(current["settings"], before["settings"]);
    assert_eq!(
        current["local_agents"]["claude-code"]["folder"],
        json!(private)
    );
    assert_eq!(current["local_agents"]["claude-code"]["custom"], true);
    assert_eq!(fs::read_dir(&private)?.count(), 0);
    let persisted = config::read(home.path())?;
    assert_eq!(persisted["agent_folders"]["claude-code"], json!(private));
    assert_eq!(persisted["configured"], false);
    let board = app.snapshot("board_list", &json!({}), &actor("local"))?;
    assert!(board.get("local_agents").is_none());
    assert!(board.get("settings").is_none());
    app.set_agent_folder(&json!({"provider":"claude-code","folder":null}))?;
    let reset = config::load(home.path())?;
    assert!(reset["agent_folders"]["claude-code"].is_null());
    assert_eq!(reset["agent_folders"]["codex"], json!(other));
    Ok(())
}

#[test]
fn adding_and_removing_profiles_preserves_existing_files_and_settings() -> Result<()> {
    let (app, home) = sandbox()?;
    let first = home.path().join("primary");
    let second = home.path().join("other profile");
    for folder in [&first, &second] {
        fs::create_dir(folder)?;
    }
    fs::write(first.join("settings.json"), "existing")?;
    let edit = |mut change: Value| {
        change["provider"] = json!("claude-code");
        app.set_agent_folder(&change)
    };
    let saved = || -> Result<Value> {
        Ok(config::read(home.path())?["agent_folders"]["claude-code"].take())
    };
    edit(json!({"add":[first, first.join(".")]}))?;
    assert_eq!(saved()?, json!([null, first]));
    edit(json!({"remove":null}))?;
    assert_eq!(saved()?, json!(first));
    for invalid in [
        json!({"add":[second, home.path()]}),
        json!({"add":[second, "relative"]}),
        json!({"add":[]}),
        json!({"add":[second],"remove":first}),
        json!({"remove":second}),
    ] {
        assert!(edit(invalid).is_err());
        assert_eq!(saved()?, json!(first));
    }
    edit(json!({"add":[second, first, second]}))?;
    assert!(edit(json!({"folder":null})).is_err());
    assert_eq!(saved()?, json!([first, second]));
    let snapshot = app.snapshot("snapshot", &json!({}), &Value::Null)?;
    assert!(snapshot["settings"].get("agent_folders").is_none());
    assert_eq!(
        snapshot["local_agents"]["claude-code"]["folders"][1]["folder"],
        json!(second)
    );
    assert_eq!(
        snapshot["local_agents"]["codex"]["folders"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    edit(json!({"remove":first}))?;
    assert_eq!(saved()?, json!(second));
    assert_eq!(fs::read_to_string(first.join("settings.json"))?, "existing");
    fs::remove_dir(&second)?;
    edit(json!({"remove":second}))?;
    assert_eq!(saved()?, Value::Null);
    Ok(())
}

fn session_hook(app: &App, event: &str, session: &str) -> Result<Value> {
    app.dispatch(
        std::process::id(),
        "hook",
        json!({"provider":"codex", "event":event, "session_id":session, "thread_id":session, "cwd":app.home}),
    )
}

fn claim_in_session(app: &App, session: &str, resume: bool) -> Result<Value> {
    session_hook(app, "SessionStart", session)?;
    app.dispatch(
        std::process::id(),
        "task_claim",
        json!({"card":"org/repo#2", "clientInfo":{"name":"codex"}, "thread_id":session,
               "resume":resume, "cwd":app.home, "github_state":{"assignee":"none", "state":"open"}}),
    )
}

fn start_claimed_session(app: &App) -> Result<Value> {
    let claim = claim_in_session(app, "chat", false)?;
    assert_eq!(claim["result"], "granted");
    Ok(claim["holder"].clone())
}

fn restart_sessions(app: &App) -> Result<()> {
    let mut s = app.shared.lock();
    s.store = Store::open(&app.home.join("state.sqlite"), "one")?;
    s.sessions = Sessions::restore_claims(&s.store, "one")?;
    s.sessions.refresh();
    Ok(())
}

#[test]
fn resume_checks_the_claiming_directory_independently_of_the_hook() -> Result<()> {
    let (app, dir) = sandbox()?;
    let caller = dir.path().join("caller");
    let claim = |session: &str, cwd: &std::path::Path, resume: bool| {
        app.dispatch(
            std::process::id(),
            "task_claim",
            json!({"card":"org/repo#2", "clientInfo":{"name":"codex"}, "thread_id":session,
                   "resume":resume, "cwd":cwd, "github_state":authored(2)}),
        )
    };
    session_hook(&app, "SessionStart", "first")?;
    let first = claim("first", &caller, false)?;
    assert_eq!(first["result"], "granted");
    assert_eq!(first["holder"]["cwd"], json!(caller));
    assert_eq!(app.shared.lock().sessions.list()[0]["cwd"], json!(app.home));
    session_hook(&app, "SessionEnd", "first")?;
    session_hook(&app, "SessionStart", "second")?;
    assert_eq!(claim("second", dir.path(), true)?["result"], "denied");
    assert_eq!(claim("second", &caller, true)?["result"], "granted");
    Ok(())
}

#[test]
fn session_end_survives_restart_without_releasing_the_claim() -> Result<()> {
    for ended in [false, true] {
        for restart in [false, true] {
            let (app, _dir) = sandbox()?;
            let original = start_claimed_session(&app)?;
            if ended {
                let summary = app.shared.lock().store.summary()?;
                session_hook(&app, "SessionEnd", "chat")?;
                assert_eq!(app.shared.lock().store.summary()?, summary);
            }
            if restart {
                restart_sessions(&app)?;
            }
            let sessions = app.shared.lock().sessions.list();
            assert_eq!(
                sessions.is_empty(),
                ended,
                "ended={ended}, restart={restart}"
            );
            let card = app.shared.lock().lookup("gh:org/repo#2")?;
            assert!(peglane_core::verify(&card, &original, Some(1)));
            let reply = claim_in_session(&app, "different", true)?;
            assert_eq!(reply["result"], if ended { "granted" } else { "denied" });
            assert_eq!(
                reply["holder"]["session"],
                if ended { "different" } else { "chat" }
            );
        }
    }
    Ok(())
}

#[test]
fn ending_a_previous_run_does_not_interrupt_a_resumed_conversation() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let mut old = start_claimed_session(&app)?;
    session_hook(&app, "SessionEnd", "chat")?;
    restart_sessions(&app)?;
    session_hook(&app, "SessionStart", "chat")?;
    let card = app.shared.lock().lookup("gh:org/repo#2")?;
    assert!(peglane_core::verify(&card, &old, Some(1)));
    assert_ne!(card["holder"]["run_id"], old["run_id"]);
    old["state"] = json!("interrupted");
    app.shared.lock().observe_run(&old)?;
    app.dispatch(
        std::process::id(),
        "hook",
        json!({"provider":"codex", "event":"SessionEnd", "session_id":"chat",
               "thread_id":"chat", "run_id":old["run_id"], "cwd":app.home}),
    )?;
    assert_eq!(app.shared.lock().sessions.list().len(), 1);
    let mut remote = card["holder"].clone();
    remote["state"] = json!("interrupted");
    remote["node_id"] = json!("other");
    app.shared.lock().observe_run(&remote)?;
    restart_sessions(&app)?;
    let sessions = app.shared.lock().sessions.list();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["run_id"], card["holder"]["run_id"]);
    Ok(())
}

#[test]
fn first_hook_rebinds_the_local_holder_by_run() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let params = json!({"card":"org/repo#2","github_state":{"assignee":"none","state":"open"}});
    let mut holder = actor("run");
    assert_eq!(app.claim(&params, &holder, false)?["result"], "granted");
    holder["session"] = json!("chat");
    let mut s = app.shared.lock();
    assert!(s.store.rebind_candidates(&actor("other"))?.is_empty());
    s.observe_run(&holder)?;
    assert!(peglane_core::verify(&s.card(&params)?, &holder, Some(1)));
    Ok(())
}

#[test]
fn filtered_lists_and_empty_inbox_skip_the_full_board() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let me = actor("owner");
    let other = actor("other");
    let params = json!({"card":"org/repo#1","github_state":authored(1)});
    app.claim(&params, &me, false)?;
    let candidates = |method: &str, p: &Value, actor: &Value| -> Result<usize> {
        let board = app
            .shared
            .lock()
            .prepare_board(method, p, actor, &[], Utc::now())?;
        let (reader, mut data) = board.data.unwrap();
        Ok(data.candidates(reader)?.len())
    };
    assert_eq!(candidates("inbox", &json!({}), &other)?, 0);
    assert_eq!(candidates("board_list", &json!({"mine":true}), &other)?, 0);
    assert_eq!(candidates("board_list", &json!({"mine":true}), &me)?, 1);
    let inbox = app.snapshot("inbox", &json!({}), &other)?;
    assert_eq!(inbox["cards"], json!([]));
    for filter in [
        json!({"mine":true}),
        json!({"column":"doing"}),
        json!({"to_me":true}),
    ] {
        let list = app.snapshot("board_list", &filter, &me)?;
        assert_eq!(list["cards"][0]["id"], "gh:org/repo#1");
    }
    Ok(())
}

#[test]
fn idle_session_skips_unrelated_cards() -> Result<()> {
    let (app, _dir) = sandbox()?;
    app.shared.lock().store.append_many((1..=1000).map(|n| {
        (
            format!("gh:org/repo#{n}"),
            json!({
                "op":"github","fields":sync::github_fields("org/repo", n, &authored(n))
            }),
        )
    }))?;
    let client = json!({"clientInfo":{"name":"codex"}, "thread_id":"idle"});
    let status = app.dispatch(std::process::id(), "whoami", client)?;
    assert_eq!(status["session"]["state"], "active");
    assert!(
        app.shared
            .lock()
            .store
            .rebind_candidates(&status["session"])?
            .is_empty()
    );
    assert_eq!(session_hook(&app, "Stop", "idle")?["requests"], json!([]));
    assert_eq!(app.shared.lock().sessions.list()[0]["state"], "waiting");
    assert_eq!(
        session_hook(&app, "SessionEnd", "idle")?["requests"],
        json!([])
    );
    assert!(app.shared.lock().sessions.list().is_empty());
    Ok(())
}

#[test]
fn quiet_hooks_keep_state_and_clear_only_the_ended_runs_history() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let request = app.create(&json!({"title":"Test"}), &actor("sender"), true)?;
    let start = session_hook(&app, "SessionStart", "chat")?;
    assert_eq!(start["requests"], json!([request["card"]]));
    let run = app.shared.lock().sessions.list()[0]["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    {
        let mut s = app.shared.lock();
        for id in [run.as_str(), "other"] {
            s.last_reply
                .entry(id.into())
                .or_default()
                .lock()
                .unwrap()
                .insert("R1".into(), json!("seen"));
        }
        s.announced.insert("other".into(), HashSet::new());
    }
    assert_eq!(session_hook(&app, "Stop", "chat")?["requests"], json!([]));
    assert_eq!(
        session_hook(&app, "UserPromptSubmit", "chat")?["requests"],
        json!([])
    );
    assert_eq!(app.shared.lock().last_reply.len(), 2);
    let second = app.create(&json!({"title":"Second"}), &actor("sender"), true)?;
    assert_eq!(
        session_hook(&app, "UserPromptSubmit", "chat")?["requests"],
        json!([second["card"]])
    );
    session_hook(&app, "SessionEnd", "chat")?;
    let s = app.shared.lock();
    assert!(!s.announced.contains_key(&run));
    assert!(s.announced.contains_key("other"));
    assert_eq!(s.last_reply.len(), 1);
    assert!(s.last_reply.contains_key("other"));
    Ok(())
}

impl App {
    fn refresh_created(
        &self,
        fetch: impl FnOnce() -> Result<(String, Vec<Value>)>,
    ) -> Result<Value> {
        self.refresh_issues(fetch, |_, _| Ok(vec![]))
    }
}

fn closed_issue(n: u64) -> Value {
    let mut issue = authored(n);
    issue["state"] = json!("closed");
    issue["repo"] = json!("org/repo");
    issue["closed_at"] = json!("2026-01-02T03:04:05Z");
    issue
}

#[test]
fn manual_refresh_fills_a_release_time_without_counting_another_completion() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let owner = actor("first");
    let fetch = || Ok(("me".into(), vec![authored(1)]));
    app.refresh_created(fetch)?;
    let p = json!({"card":"org/repo#1", "github_state":authored(1)});
    let mut release = app.claim(&p, &owner, false)?;
    app.task(
        "task_update",
        &json!({"card":release["card"],"pr":12}),
        &owner,
        false,
    )?;
    release["completed"] = json!(true);
    release["github_state"] = json!({"kind":"issue","state":"closed"});
    assert_eq!(
        app.task("task_release", &release, &owner, false)?["ok"],
        true
    );
    let mut expected = app.shared.lock().card(&p)?;
    assert_eq!(expected["status"], "done");
    assert!(expected["closed_at"].is_null());
    let snapshot = app.snapshot("snapshot", &json!({}), &Value::Null)?;
    let result = app.refresh_issues(
        || Ok(("me".into(), vec![])),
        |repo, numbers| {
            assert_eq!((repo, numbers), ("org/repo", &[1][..]));
            assert!(app.shared.0.try_lock().is_ok());
            Ok(vec![closed_issue(1)])
        },
    )?;
    assert_eq!(result["closed"], 0);
    assert_eq!(result["unchecked"], 0);
    expected["closed_at"] = closed_issue(1)["closed_at"].clone();
    assert_eq!(app.shared.lock().card(&p)?, expected);
    let changed = app.snapshot(
        "snapshot",
        &json!({"cards_version":snapshot["cards_version"]}),
        &Value::Null,
    )?;
    assert_eq!(changed["cards"][0]["closed_at"], expected["closed_at"]);
    app.refresh_issues(
        || Ok(("me".into(), vec![])),
        |_, _| panic!("already filled"),
    )?;
    app.refresh_created(fetch)?;
    let reopened = app.shared.lock().card(&p)?;
    assert_eq!(reopened["status"], "todo");
    assert!(reopened["closed_at"].is_null());
    Ok(())
}

#[test]
fn closure_time_poll_repairs_peer_cards_in_batches_and_skips_unknown_results() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let mut peer = Store::open(std::path::Path::new(":memory:"), "peer")?;
    let limit = github::LOOKUP_BATCH as u64;
    let time = Utc::now();
    for n in 1..=limit + 1 {
        peer.append(
            &format!("gh:org/repo#{n}"),
            json!({
                "op":"github","at":(time + chrono::Duration::seconds(n as i64)).to_rfc3339(),
                "fields":{"kind":"issue","repo":"org/repo","number":n,"status":"done"}
            }),
        )?;
    }
    for (n, kind, at) in [
        (91, "pr", time),
        (92, "issue", time - chrono::Duration::days(31)),
    ] {
        peer.append(&format!("gh:org/repo#{n}"), json!({
            "op":"github","at":at.to_rfc3339(),"fields":{"kind":kind,"repo":"org/repo","number":n,"status":"done"}
        }))?;
    }
    app.shared.lock().store.apply(peer.delta(&json!({}))?)?;
    let mut deferred = sync::ClosureRetries::default();
    app.backfill_closure_times(Some(&mut deferred), |repo, numbers| {
        assert_eq!(repo, "org/repo");
        assert_eq!(numbers, (2..=limit + 1).collect::<Vec<_>>());
        let mut rows = (1..=limit).map(closed_issue).collect::<Vec<_>>();
        rows[1]["kind"] = json!("pr");
        rows[2]["state"] = json!("open");
        rows[3]["repo"] = json!("other/repo");
        rows[4]["closed_at"] = json!("invalid");
        rows[5]["closed_at"] = Value::Null;
        app.shared.lock().store.append(
            "gh:org/repo#7",
            json!({
                "op":"github","at":now(),"fields":{"status":"todo"}
            }),
        )?;
        Ok(rows)
    })?;
    app.backfill_closure_times(Some(&mut deferred), |_, numbers| {
        assert_eq!(numbers, [1]);
        bail!("inaccessible")
    })?;
    app.backfill_closure_times(Some(&mut deferred), |_, _| panic!("early retry"))?;
    let delta = app.shared.lock().store.delta(&peer.summary()?)?;
    peer.apply(delta.clone())?;
    peer.apply(delta)?;
    for n in 1..=limit + 1 {
        let id = format!("gh:org/repo#{n}");
        let card = peer.get(&id)?.unwrap();
        assert_eq!(app.shared.lock().store.get(&id)?, Some(card.clone()));
        assert_eq!(card["closed_at"].is_string(), (8..=limit).contains(&n));
    }
    assert_eq!(peer.get("gh:org/repo#7")?.unwrap()["status"], "todo");
    Ok(())
}

#[test]
fn closure_poll_rechecks_changed_boards_and_due_retries() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let mut retries = sync::ClosureRetries::default();
    let add = |repo: &str| {
        let fields = json!({"kind":"issue","repo":repo,"number":1,"status":"done"});
        app.shared.lock().store.append(
            &format!("gh:{repo}#1"),
            json!({"op":"github","at":now(),"fields":fields}),
        )
    };
    add("org/one")?;
    app.backfill_closure_times(Some(&mut retries), |_, _| bail!("offline"))?;
    app.backfill_closure_times(Some(&mut retries), |_, _| panic!("early retry"))?;
    let idle = retries.idle.unwrap();
    app.backfill_closure_times(Some(&mut retries), |_, _| panic!("early retry"))?;
    assert_eq!(retries.idle, Some(idle));
    add("org/two")?;
    let mut calls = Vec::new();
    let mut lookup = |repo: &str, _: &[u64]| {
        calls.push(repo.to_owned());
        Ok(Vec::new())
    };
    app.backfill_closure_times(Some(&mut retries), &mut lookup)?;
    app.backfill_closure_times(Some(&mut retries), &mut lookup)?;
    assert_eq!(calls, ["org/two"]);
    let due = Instant::now();
    retries.idle.as_mut().unwrap().2 = Some(due);
    retries.waiting.insert("gh:org/one#1".into(), due);
    app.backfill_closure_times(Some(&mut retries), |repo, _| {
        calls.push(repo.to_owned());
        Ok(Vec::new())
    })?;
    assert_eq!(calls, ["org/two", "org/one"]);
    calls.clear();
    app.backfill_closure_times(None, |repo, _| {
        calls.push(repo.to_owned());
        Ok(Vec::new())
    })?;
    assert_eq!(calls, ["org/one", "org/two"]);
    Ok(())
}

#[test]
fn manual_refresh_completes_an_interrupted_claim_and_preserves_reopening() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let fetch = || Ok(("Me".into(), vec![authored(1)]));
    app.refresh_created(fetch)?;
    let owner = actor("first");
    let p = json!({"card":"org/repo#1", "github_state":authored(1)});
    let claim = app.claim(&p, &owner, false)?;
    app.task(
        "task_update",
        &json!({"card":claim["card"],"note":"in progress"}),
        &owner,
        false,
    )?;
    // The local session is no longer live but its claim is still persisted.
    let before = app.shared.lock().card(&p)?;
    assert_eq!(before["status"], "doing");
    assert_eq!(board(&app)?[0]["holder"]["state"], "interrupted");
    let result = app.refresh_issues(
        || Ok(("me".into(), vec![])),
        |repo, numbers| {
            assert_eq!((repo, numbers), ("org/repo", &[1][..]));
            assert!(app.shared.0.try_lock().is_ok());
            Ok(vec![closed_issue(1)])
        },
    )?;
    let done = app.shared.lock().card(&p)?;
    assert_eq!(done["status"], "done");
    assert!(done["holder"].is_null());
    assert_eq!(done["closed_at"], "2026-01-02T03:04:05Z");
    assert_eq!(done["thread"], before["thread"]);
    assert_eq!(done["created_feed"], "me");
    assert_eq!(result["closed"], 1);
    assert_eq!(board(&app)?[0]["status"], "done");
    app.refresh_issues(
        || Ok(("me".into(), vec![])),
        |_, _| panic!("already closed"),
    )?;
    assert_eq!(app.shared.lock().card(&p)?, done);
    app.refresh_created(fetch)?;
    let reopened = app.shared.lock().card(&p)?;
    assert_eq!(reopened["status"], "todo");
    assert!(reopened["closed_at"].is_null());
    assert_eq!(reopened["thread"], before["thread"]);
    Ok(())
}

#[test]
fn manual_refresh_checks_review_and_watched_issues_without_overwriting_new_work() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let a = actor("first");
    let claim = |n| {
        app.claim(
            &json!({"card":format!("org/repo#{n}"), "github_state":authored(n)}),
            &a,
            false,
        )
    };
    app.refresh_created(|| Ok(("me".into(), vec![authored(1), authored(2), authored(3)])))?;
    claim(1)?;
    app.task(
        "task_update",
        &json!({"card":"org/repo#1","pr":10}),
        &a,
        false,
    )?;
    assert_eq!(
        app.shared.lock().lookup("gh:org/repo#1")?["status"],
        "review"
    );
    {
        let mut s = app.shared.lock();
        s.store.append(
            "gh:org/repo#4",
            json!({
                "op":"github","fields":sync::github_fields("org/repo",4,&authored(4)),"at":now()
            }),
        )?;
    }
    let result = app.refresh_issues(
        || Ok(("me".into(), vec![authored(2)])),
        |repo, numbers| {
            assert_eq!(repo, "org/repo");
            assert_eq!(numbers, [1, 3, 4]);
            claim(3)?;
            Ok(vec![closed_issue(1), closed_issue(3), closed_issue(4)])
        },
    )?;
    assert_eq!(result["closed"], 2);
    assert_eq!(result["unchecked"], 1);
    assert_eq!(result["created_ids"], json!(["gh:org/repo#2"]));
    let s = app.shared.lock();
    for (n, expected) in [(1, "done"), (2, "todo"), (3, "doing"), (4, "done")] {
        assert_eq!(s.lookup(&format!("gh:org/repo#{n}"))?["status"], expected);
    }
    Ok(())
}

#[test]
fn manual_refresh_ignores_missing_inaccessible_and_mismatched_issues() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let a = actor("first");
    for n in 1..=5 {
        let repo = if n == 5 { "private/repo" } else { "org/repo" };
        let mut issue = authored(n);
        issue["repo"] = json!(repo);
        app.claim(
            &json!({"card":format!("{repo}#{n}"), "github_state":issue}),
            &a,
            false,
        )?;
    }
    let result = app.refresh_issues(
        || Ok(("me".into(), vec![])),
        |repo, _| {
            if repo == "private/repo" {
                bail!("inaccessible");
            }
            let mut wrong = closed_issue(1);
            wrong["repo"] = json!("another/repo");
            let mut pr = closed_issue(2);
            pr["kind"] = json!("pr");
            Ok(vec![wrong, pr, closed_issue(4)])
        },
    )?;
    assert_eq!(result["closed"], 1);
    assert_eq!(result["unchecked"], 4);
    let cards = board(&app)?;
    assert_eq!(cards.len(), 5);
    for card in cards {
        assert_eq!(
            card["status"],
            if card["number"] == 4 { "done" } else { "doing" }
        );
    }
    Ok(())
}

#[test]
fn created_refresh_is_atomic_idempotent_and_reversible() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let mut other = authored(1);
    other["repo"] = json!("Elsewhere/Project");
    let mut assigned = authored(2);
    assigned["assignee"] = json!("self");
    assigned["assignees"] = json!(["Me"]);
    let mut linked = authored(3);
    linked["pr"] = json!(42);
    let mut branch = authored(4);
    branch["branch"] = json!(true);
    let fetch = || {
        Ok((
            "Me".into(),
            vec![
                authored(1),
                other.clone(),
                authored(1),
                assigned.clone(),
                linked.clone(),
                branch.clone(),
            ],
        ))
    };
    let reply = app.refresh_created(fetch)?;
    assert_eq!(reply["login"], "Me");
    assert_eq!(
        reply["created_ids"],
        json!(["gh:elsewhere/project#1", "gh:org/repo#1", "gh:org/repo#2"])
    );
    let initial = board(&app)?;
    assert_eq!(initial.len(), 3);
    assert!(initial.iter().all(|c| c["status"] == "todo"));
    let card = app.shared.lock().lookup("gh:org/repo#2")?;
    assert_eq!(card["assignees"], json!(["Me"]));
    assert!(card["holder"].is_null());
    let cursor = app.shared.lock().store.summary()?;
    assert_eq!(app.refresh_created(fetch)?, reply);
    assert!(app.refresh_created(|| bail!("incomplete page")).is_err());
    let mut invalid = authored(9);
    invalid["repo"] = json!("invalid");
    assert!(
        app.refresh_created(|| Ok(("Other".into(), vec![authored(5), invalid])))
            .is_err()
    );
    assert_eq!(app.shared.lock().store.summary()?, cursor);
    assert_eq!(board(&app)?, initial);

    // Assignment alone keeps the card visible. Only a missing row or a link
    // to active work hides it, and returning rows reuse the same key.
    assigned["number"] = json!(1);
    assigned["assignee"] = json!("other");
    assigned["assignees"] = json!(["Other"]);
    let reply = app.refresh_created(|| Ok(("ME".into(), vec![assigned.clone()])))?;
    assert_eq!(reply["created_ids"], json!(["gh:org/repo#1"]));
    let visible = board(&app)?;
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0]["status"], "todo");
    assert_eq!(visible[0]["assignees"], json!(["Other"]));
    assigned["branch"] = json!(true);
    let reply = app.refresh_created(|| Ok(("ME".into(), vec![assigned])))?;
    assert_eq!(reply["created_ids"], json!([]));
    assert!(board(&app)?.is_empty());
    let hidden = app.shared.lock().lookup("gh:org/repo#1")?;
    assert_eq!(hidden["status"], "todo");
    let mut changed = authored(1);
    changed["title"] = json!("Renamed");
    app.refresh_created(|| Ok(("me".into(), vec![changed])))?;
    let reappeared = board(&app)?;
    assert_eq!(reappeared.len(), 1);
    assert_eq!(reappeared[0]["title"], "Renamed");
    assert_eq!(reappeared[0]["id"], hidden["id"]);
    Ok(())
}

#[test]
fn created_refresh_reopens_only_the_same_accounts_completed_issue() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let a = actor("first");
    let fetch = || Ok(("Me".into(), vec![authored(2)]));
    let imported = app.refresh_created(fetch)?;
    let p = json!({"card":"org/repo#2", "github_state":authored(2)});
    let mut release = app.claim(&p, &a, false)?;
    release["completed"] = json!(true);
    release["github_state"] = json!({"kind":"issue", "state":"closed",
        "closed_at":"2026-12-26T10:32:53Z"});
    // A response already in flight at completion is too old to reopen this card.
    let stale = app.refresh_created(|| {
        assert_eq!(app.task("task_release", &release, &a, false)?["ok"], true);
        fetch()
    })?;
    assert_eq!(stale["created_ids"], json!([]));
    let done = app.shared.lock().card(&p)?;
    assert_eq!(done["status"], "done");
    assert_eq!(done["closed_at"], "2026-12-26T10:32:53Z");
    let other = app.refresh_created(|| Ok(("Other".into(), vec![authored(2)])))?;
    assert_eq!(other["created_ids"], json!([]));
    assert_eq!(app.shared.lock().card(&p)?, done);

    assert_eq!(app.refresh_created(fetch)?, imported);
    let reopened = app.shared.lock().card(&p)?;
    assert_eq!(reopened["status"], "todo");
    assert!(reopened["closed_at"].is_null());
    for key in ["id", "thread", "generation", "created_feed"] {
        assert_eq!(reopened[key], done[key]);
    }
    assert_eq!(app.claim(&p, &a, false)?["result"], "granted");
    Ok(())
}

#[test]
fn created_refresh_protects_existing_work_and_monitoring() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let a = actor("first");
    app.create(&json!({"title":"keep request"}), &a, true)?;
    app.refresh_created(|| Ok(("me".into(), vec![authored(1), authored(2), authored(3)])))?;
    {
        let mut s = app.shared.lock();
        for n in 3..=5 {
            let mut data = authored(n);
            if n == 5 {
                data["state"] = json!("closed");
            }
            s.store.append(
                &format!("gh:org/repo#{n}"),
                json!({
                    "op":"github", "fields":sync::github_fields("org/repo", n, &data), "at":now()
                }),
            )?;
        }
    }
    let result = app.refresh_created(|| {
        // Claims can arrive over IPC while GitHub is being queried.
        for n in 1..=2 {
            let p = json!({"card":format!("org/repo#{n}"),"github_state":authored(n)});
            assert_eq!(app.claim(&p, &a, false)?["result"], "granted");
        }
        app.task(
            "task_update",
            &json!({"card":"org/repo#2","pr":42}),
            &a,
            false,
        )?;
        let mut rows: Vec<_> = (1..=5).map(authored).collect();
        for row in &mut rows {
            row["assignee"] = json!("self");
            row["assignees"] = json!(["me"]);
        }
        Ok(("me".into(), rows))
    })?;
    assert_eq!(
        result["created_ids"],
        json!(["gh:org/repo#3", "gh:org/repo#4"])
    );
    let before = board(&app)?;
    app.refresh_created(|| Ok(("me".into(), vec![])))?;
    assert_eq!(board(&app)?, before);
    assert_eq!(before.len(), 6);
    let s = app.shared.lock();
    assert_eq!(s.lookup("gh:org/repo#1")?["holder"]["session"], "first");
    assert_eq!(s.lookup("gh:org/repo#2")?["status"], "review");
    assert_eq!(s.lookup("gh:org/repo#2")?["pr"], 42);
    assert_eq!(s.lookup("gh:org/repo#5")?["status"], "done");
    Ok(())
}

#[test]
fn created_account_changes_are_scoped_to_the_refreshing_pc() -> Result<()> {
    let (first, _a) = sandbox_node("one")?;
    let (peer, _b) = sandbox_node("two")?;
    let (passive, _c) = sandbox_node("three")?;
    let replicate = |from: &App, to: &App| -> Result<()> {
        let summary = to.shared.lock().store.summary()?;
        let events = from.shared.lock().store.delta(&summary)?;
        to.shared.lock().store.apply(events)
    };
    first.refresh_created(|| Ok(("alice".into(), vec![authored(1)])))?;
    replicate(&first, &peer)?;
    assert_eq!(board(&peer)?[0]["number"], 1);
    first.refresh_created(|| Ok(("bob".into(), vec![authored(2)])))?;
    replicate(&first, &passive)?;
    assert_eq!(board(&passive)?.len(), 1);
    assert_eq!(board(&passive)?[0]["number"], 2);
    peer.refresh_created(|| Ok(("alice".into(), vec![authored(1)])))?;
    replicate(&peer, &first)?;
    replicate(&first, &peer)?;
    replicate(&first, &passive)?;
    assert_eq!(board(&first)?.len(), 1);
    assert_eq!(board(&first)?[0]["number"], 2);
    assert_eq!(board(&peer)?.len(), 1);
    assert_eq!(board(&peer)?[0]["number"], 1);
    assert_eq!(board(&passive)?.len(), 2);
    Ok(())
}

#[test]
fn force_release_targets_the_claim_confirmed_before_sync() -> Result<()> {
    let (first, _a) = sandbox_node("one")?;
    let (second, _b) = sandbox_node("two")?;
    let request = json!({"card":"org/repo#2","github_state":{"assignee":"none","state":"open"}});
    let mut later = actor("later");
    later["node_id"] = json!("two");
    assert_eq!(first.claim(&request, &actor("first"), false)?["ok"], true);
    // Order the proposals without sharing the winning event yet.
    let stamp = first.shared.lock().store.stamp();
    second.shared.lock().store.observe(&stamp);
    assert_eq!(second.claim(&request, &later, false)?["ok"], true);
    let confirmation = |card: &Value| {
        json!({
            "card":card["id"],"generation":card["generation"],"stamp":card["stamp"]
        })
    };
    let stale = confirmation(&board(&second)?[0]);
    let summary = second.shared.lock().store.summary()?;
    let events = first.shared.lock().store.delta(&summary)?;
    second.shared.lock().store.apply(events)?;
    let current = &board(&second)?[0];
    assert_eq!(current["generation"], stale["generation"]);
    assert_ne!(current["stamp"], stale["stamp"]);
    assert_eq!(current["holder"]["session"], "first");
    assert_eq!(current["conflict"], true);

    let fresh = confirmation(current);
    let release = |args: &Value| second.task("force_release", args, &later, true);
    assert_eq!(release(&stale)?["result"], "denied");
    assert_eq!(
        release(&json!({"card":fresh["card"],"generation":1}))?["result"],
        "denied"
    );
    assert_eq!(
        release(&json!({"card":fresh["card"],"generation":0,"stamp":fresh["stamp"]}))?["result"],
        "denied"
    );
    assert_eq!(
        second.task("force_release", &fresh, &later, false)?["result"],
        "denied"
    );
    assert_eq!(&board(&second)?[0], current);
    assert_eq!(release(&fresh)?["ok"], true);
    let released = &board(&second)?[0];
    assert!(released["holder"].is_null());
    assert_eq!(released["conflict"], false);
    Ok(())
}

#[test]
fn attachment_access_respects_approval_and_task_get_reports_missing_objects() -> Result<()> {
    let (app, dir) = sandbox()?;
    let creator = actor("first");
    let recipient = actor("second");
    let source = dir.path().join("source");
    fs::write(&source, "abc")?;
    let request = app.create(
        &json!({"title":"file","attach":[source],"to":{"os":"windows"}}),
        &creator,
        false,
    )?;
    let params = json!({"card":request["card"]});
    let card = app.shared.lock().card(&params)?;
    let hash = &card["attachments"][0]["hash"];
    let object = dir.path().join("objects").join(hash.as_str().unwrap());
    let destination = dir.path().join("saved");
    let save = json!({"card":request["card"],"hash":hash,"path":destination});
    let get = || app.task("task_get", &params, &recipient, false);
    let save = || app.task("attachment_save", &save, &recipient, false);
    assert!(get().is_err());
    assert!(save().is_err());
    assert!(!destination.try_exists()?);

    let approval = json!({"card":request["card"],"approval_hash":card["approval_hash"]});
    app.task("approve", &approval, &creator, true)?;
    app.net().set_paused(true);
    assert_eq!(get()?["missing"], json!([]));
    save()?;
    assert_eq!(fs::read(&destination)?, b"abc");
    fs::write(&object, "xyz")?;
    assert_eq!(get()?["missing"], json!([hash]));
    fs::write(&object, "abc")?;
    assert_eq!(get()?["missing"], json!([]));
    assert!(save().is_err());
    Ok(())
}

#[test]
fn approval_covers_exact_version_and_hook_only_announces_new_ids() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let (a, b) = (actor("first"), actor("second"));
    let created = app.create(
        &json!({"title":"external text","body":"first","to":{"os":"windows"}}),
        &a,
        false,
    )?;
    let card = json!({"card":created["card"]});
    let request = |event: &str| {
        app.snapshot("hook", &json!({"event":event}), &b).unwrap()["requests"].clone()
    };
    assert_eq!(request("SessionStart"), json!([]));
    assert!(app.task("task_get", &card, &b, false).is_err());
    assert_eq!(app.claim(&card, &b, false)?["ok"], false);
    let old = app.shared.lock().card(&card)?;
    let approval = json!({"card":created["card"],"approval_hash":old["approval_hash"]});
    assert!(
        app.dispatch(std::process::id(), "approve", approval.clone())
            .is_err()
    );
    assert!(
        app.dispatch(std::process::id(), "install_skill", json!({}))
            .is_err()
    );
    app.task("approve", &approval, &a, true)?;
    assert_eq!(request("UserPromptSubmit"), json!([created["card"]]));
    assert_eq!(request("UserPromptSubmit"), json!([]));
    app.task(
        "task_update",
        &json!({"card":created["card"],"body":"edited"}),
        &a,
        false,
    )?;
    assert!(app.task("approve", &approval, &a, true).is_err());
    assert!(app.task("task_get", &card, &b, false).is_err());
    assert_eq!(app.snapshot("inbox", &json!({}), &b)?["cards"], json!([]));
    Ok(())
}

#[test]
fn inbox_delivers_replies_once_even_when_session_prefixes_match() -> Result<()> {
    for session in ["019a-B", "019b-B"] {
        let (app, _dir) = sandbox()?;
        let (creator, mut holder) = (actor("019a-A"), actor(session));
        let request = app.create(&json!({"title":"test"}), &creator, false)?;
        let card = app.shared.lock().card(&request)?;
        let approval = json!({"card":card["id"],"approval_hash":card["approval_hash"]});
        app.task("approve", &approval, &creator, true)?;
        assert_eq!(app.claim(&request, &holder, false)?["ok"], true);
        let reply = json!({"card":card["id"],"status":"review","note":"ready"});
        app.task("task_update", &reply, &holder, false)?;

        let inbox = |who: &Value| -> Result<Value> {
            Ok(app.snapshot("inbox", &json!({}), who)?["cards"].take())
        };
        let first = inbox(&creator)?;
        assert_eq!(first.as_array().unwrap().len(), 1, "{session}");
        assert_eq!(first[0]["id"], card["id"]);
        let entry = first[0]["thread"].as_array().unwrap().last().unwrap();
        assert_eq!(entry["note"], "ready");
        assert_eq!(entry["author"], display(&holder));
        assert_eq!(
            entry["author_id"],
            json!({"node_id":"one","provider":"codex","session":session})
        );
        assert_eq!(inbox(&creator)?, json!([]));
        holder["node"] = json!("Renamed");
        holder["run_id"] = json!("resumed");
        assert_eq!(inbox(&holder)?, json!([]));
    }
    Ok(())
}

#[test]
fn inbox_reads_legacy_comments_alongside_new_replies() -> Result<()> {
    let (app, dir) = sandbox()?;
    let me = actor("first");
    let request = app.create(&json!({"title":"test"}), &me, true)?;
    assert_eq!(app.claim(&request, &me, false)?["ok"], true);
    let id = request["card"].as_str().unwrap();
    let legacy = |author: &Value| {
        app.shared.lock().store.append(
            id,
            json!({"op":"comment","note":"legacy","at":now(),"author":display(author)}),
        )
    };
    let inbox = || -> Result<Value> { Ok(app.snapshot("inbox", &json!({}), &me)?["cards"].take()) };
    legacy(&me)?;
    assert_eq!(inbox()?, json!([]));
    legacy(&actor("second"))?;
    assert_eq!(inbox()?[0]["id"], id);
    assert_eq!(inbox()?, json!([]));

    let comment = json!({"card":id,"note":"new"});
    for (field, value) in [("node_id", "two"), ("provider", "claude-code")] {
        let mut other = me.clone();
        other[field] = json!(value);
        app.task("comment", &comment, &other, true)?;
        assert_eq!(inbox()?[0]["id"], id);
        assert_eq!(inbox()?, json!([]));
    }

    // Replay the last reply twice before its predecessors arrive.
    let mut events = app.shared.lock().store.delta(&json!({}))?;
    let last = events.as_array_mut().unwrap().pop().unwrap();
    assert_eq!(
        last["action"]["author_id"],
        json!({"node_id":"one","provider":"claude-code","session":"first"})
    );
    let mut peer = Store::open(&dir.path().join("peer.sqlite"), "peer")?;
    peer.apply(json!([last, last]))?;
    peer.apply(events)?;
    assert_eq!(peer.get(id)?, app.shared.lock().store.get(id)?);
    Ok(())
}

#[test]
fn handoff_transfers_once_and_timeout_restores_the_original_owner() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let (a, b) = (actor("first"), actor("second"));
    let p = json!({"card":"Octo/Repo#14","github_state":{"assignee":"none","state":"open"}});
    let grant = app.claim(&p, &a, false)?;
    assert_eq!(grant["result"], "granted");
    assert_eq!(app.claim(&p, &b, false)?["result"], "denied");
    let handoff = json!({"card":grant["card"],"note":"Check the build log","to":{"os":"windows"}});
    app.task("task_handoff", &handoff, &a, false)?;
    let copies = || -> Result<usize> {
        let response = app.task("task_get", &p, &b, false)?;
        Ok(response.to_string().matches("Check the build log").count())
    };
    assert_eq!(copies()?, 0);
    let c = app.shared.lock().card(&p)?;
    let params =
        json!({"card":grant["card"],"owner":c["stamp"],"approval_hash":c["approval_hash"]});
    app.task("approve", &params, &a, true)?;
    assert_eq!(copies()?, 1);
    let mut starting = b.clone();
    starting["state"] = json!("starting");
    assert_eq!(app.claim(&params, &starting, true)?["result"], "granted");
    assert_eq!(copies()?, 1);
    app.shared.lock().expire(&starting)?;
    assert_eq!(copies()?, 1);
    let c = app.shared.lock().card(&p)?;
    assert!(same(&a, &c["holder"]));
    assert_eq!(c["handoff"]["note"], "Check the build log");
    let params =
        json!({"card":grant["card"],"owner":c["stamp"],"approval_hash":c["approval_hash"]});
    assert_eq!(app.claim(&params, &starting, true)?["result"], "granted");
    app.shared.lock().observe_run(&b)?;
    let accepted = app.task("task_get", &p, &b, false)?;
    assert_eq!(copies()?, 1);
    assert!(accepted["card"]["handoff"].is_null());
    assert!(
        accepted["card"]["thread"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| { entry["note"] == "Check the build log" && entry["op"] == "handoff" })
    );
    for method in ["task_release", "task_update", "task_verify"] {
        let response = app.task(
            method,
            &json!({"card":grant["card"],"generation":grant["generation"],"note":"obsolete"}),
            &a,
            false,
        )?;
        assert_eq!(response["result"], "denied");
    }
    assert_eq!(app.task("task_verify", &p, &b, false)?["ok"], true);
    Ok(())
}

#[test]
fn reclaiming_an_issue_checks_the_released_pr_before_unlinking_it() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let a = actor("first");
    for (number, closed) in [(2, "closed"), (3, "merged")] {
        let issue = json!({"card":format!("org/repo#{number}"),"github_state":authored(number)});
        let mut grant = app.claim(&issue, &a, false)?;
        grant["pr"] = json!(42);
        assert_eq!(app.task("task_update", &grant, &a, false)?["ok"], true);
        assert_eq!(app.task("task_release", &grant, &a, false)?["ok"], true);
        let released = app.shared.lock().card(&issue)?;
        assert_eq!(released["pr"], 42);
        assert_eq!(released["status"], "review");

        let pr = |state: &str| json!({"kind":"pr", "repo":"org/repo", "number":42, "state":state});
        for response in [
            pr("open"),
            pr("unknown"),
            json!({"kind":"issue","repo":"org/repo","number":42,"state":closed}),
            json!({"kind":"pr","repo":"org/other","number":42,"state":closed}),
            json!({"kind":"pr","repo":"org/repo","number":43,"state":closed}),
        ] {
            let denied = app.claim_with_pr_lookup(&issue, &a, false, |_, _| Ok(response))?;
            assert_eq!(denied["result"], "denied");
        }
        assert!(
            app.claim_with_pr_lookup(&issue, &a, false, |_, _| bail!("unavailable"))
                .is_err()
        );
        let mut another = issue.clone();
        another["github_state"]["pr"] = json!(43);
        let blocked = app.claim_with_pr_lookup(&another, &a, false, |_, _| {
            panic!("The issue already has another open PR")
        })?;
        assert_eq!(blocked["result"], "denied");
        assert_eq!(app.shared.lock().card(&issue)?, released);

        let next = app.claim_with_pr_lookup(&issue, &a, false, |repo, n| {
            assert_eq!((repo, n), ("org/repo", 42));
            Ok(pr(closed))
        })?;
        assert_eq!(next["result"], "granted");
        let card = app.shared.lock().card(&issue)?;
        assert!(card["pr"].is_null() && card["pr_repo"].is_null());
        assert_eq!(card["status"], "doing");
    }
    Ok(())
}

#[test]
fn reclaiming_an_issue_preserves_a_link_changed_during_the_pr_lookup() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let a = actor("first");
    let pr = json!({"card":"org/fork#42","github_state":{"kind":"pr","issue":2,
        "issue_repo":"org/repo","assignee":"none","state":"open"}});
    let grant = app.claim(&pr, &a, false)?;
    assert_eq!(app.task("task_release", &grant, &a, false)?["ok"], true);
    let issue = json!({"card":"org/repo#2","github_state":authored(2)});
    let denied = app.claim_with_pr_lookup(&issue, &a, false, |repo, n| {
        assert_eq!((repo, n), ("org/fork", 42));
        let mut s = app
            .shared
            .0
            .try_lock()
            .expect("PR lookup must not lock the board");
        s.store.append(
            "gh:org/repo#2",
            json!({
                "op":"github", "fields":{"pr":43, "pr_repo":"org/other"}
            }),
        )?;
        Ok(json!({"kind":"pr","repo":repo,"number":n,"state":"closed"}))
    })?;
    assert_eq!(denied["result"], "denied");
    let card = app.shared.lock().card(&issue)?;
    assert_eq!(card["pr"], 43);
    assert_eq!(card["pr_repo"], "org/other");
    assert!(card["holder"].is_null());
    Ok(())
}

#[test]
fn each_closing_issue_requires_its_own_claim_by_the_same_pr_holder() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let (a, b) = (actor("first"), actor("second"));
    let pr = |n| json!({"card":"Octo/Repo#27","github_state":{"kind":"pr","issue":n,"assignee":"none","state":"open"}});
    let first = app.claim(&pr(14), &a, false)?;
    assert_eq!(first["card"], "gh:octo/repo#14");
    assert_eq!(app.claim(&pr(15), &b, false)?["result"], "denied");
    let next = app.claim(&pr(15), &a, false)?;
    assert_eq!(next["card"], "gh:octo/repo#15");
    assert_eq!(app.shared.lock().store.cards()?.len(), 2);
    let blocked = json!({"card":"Octo/Repo#16","pr_id":"gh:octo/repo#27",
        "holder":b, "base":0, "stamp":{"millis":1,"counter":0,"node":"other"}});
    assert_eq!(app.shared.vote(blocked)?["result"], "denied");
    let mut release = json!({"completed":true, "generation":first["generation"], "card":first["card"],
        "github_state":{"state":"closed","kind":"issue","number":14}});
    assert_eq!(
        app.task("task_release", &release, &b, false)?["result"],
        "denied"
    );
    release["generation"] = json!(0);
    assert_eq!(
        app.task("task_release", &release, &a, false)?["result"],
        "denied"
    );
    release["generation"] = first["generation"].clone();
    assert_eq!(app.task("task_release", &release, &a, false)?["ok"], true);
    assert_eq!(app.task("task_verify", &next, &a, false)?["ok"], true);
    assert_eq!(app.claim(&pr(16), &b, false)?["result"], "denied");
    Ok(())
}

#[test]
fn only_merged_pr_can_complete_a_standalone_pr_claim() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let a = actor("first");
    let pr = json!({"card":"Octo/Repo#27","github_state":{"kind":"pr","assignee":"none","state":"open"}});
    let mut p = app.claim(&pr, &a, false)?;
    p["completed"] = json!(true);
    p["github_state"] = json!({"state":"closed"});
    assert_eq!(app.task("task_release", &p, &a, false)?["result"], "denied");
    p["github_state"] = json!({"state":"MERGED","number":28});
    assert!(app.task("task_release", &p, &a, false).is_err());
    p["github_state"] = json!({"state":"MERGED","number":27});
    assert_eq!(app.task("task_release", &p, &a, false)?["ok"], true);
    assert_eq!(app.shared.lock().card(&p)?["status"], "done");
    let request = app.create(&json!({"title":"test"}), &a, true)?;
    let mut p = app.claim(&request, &a, false)?;
    p["completed"] = json!(true);
    p["github_state"] = json!({"state":"closed"});
    assert_eq!(app.task("task_release", &p, &a, false)?["result"], "denied");
    assert_eq!(app.task("task_verify", &p, &a, false)?["ok"], true);
    Ok(())
}

fn standalone_pr(state: &str) -> Value {
    json!({"kind":"pr","number":27,"assignee":"none","state":state})
}

// Expire the repository cursor between polls without waiting for the background timer.
fn poll_repo(app: &App, expected: &[u64], rows: Vec<Value>) -> Result<()> {
    app.shared.lock().store.append(
        "sync:org/repo",
        json!({"op":"github","fields":{"kind":"sync","last_sync":null},"at":now()}),
    )?;
    app.refresh_repo("org/repo", |numbers| {
        let mut numbers = numbers.to_vec();
        numbers.sort_unstable();
        assert_eq!(numbers, expected);
        Ok(rows)
    })
}

#[test]
fn repository_sync_tracks_the_last_issue_closure_across_reopening() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let open = authored(14);
    poll_repo(&app, &[], vec![open.clone()])?;
    for at in ["2026-12-26T10:32:53Z", "2026-12-27T01:40:00Z"] {
        let mut closed = open.clone();
        closed["state"] = json!("closed");
        closed["closed_at"] = json!(at);
        poll_repo(&app, &[14], vec![closed])?;
        assert_eq!(board(&app)?[0]["closed_at"], at);
        poll_repo(&app, &[], vec![open.clone()])?;
        let reopened = &board(&app)?[0];
        assert_eq!(reopened["status"], "todo");
        assert!(reopened["closed_at"].is_null());
    }
    Ok(())
}

#[test]
fn standalone_pr_sync_preserves_claim_across_close_and_reopen_until_merge() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let a = actor("first");
    let p = json!({"card":"org/repo#27","github_state":standalone_pr("open")});
    let grant = app.claim(&p, &a, false)?;
    for state in ["open", "closed", "open"] {
        poll_repo(&app, &[27], vec![standalone_pr(state)])?;
        let card = app.shared.lock().card(&p)?;
        assert_eq!(card["status"], "doing");
        assert_eq!(card["holder"], grant["holder"]);
        assert_eq!(card["generation"], grant["generation"]);
        assert_eq!(app.claim(&p, &actor("other"), false)?["result"], "denied");
    }
    assert_eq!(app.claim(&p, &a, false)?["result"], "granted");
    let mut issue = authored(14);
    let claim = json!({"card":"org/repo#14","github_state":issue});
    assert_eq!(app.claim(&claim, &a, false)?["result"], "granted");
    issue["state"] = json!("closed");
    poll_repo(&app, &[14, 27], vec![standalone_pr("merged"), issue])?;
    for id in ["gh:org/repo#27", "gh:org/repo#14"] {
        let card = app.shared.lock().lookup(id)?;
        assert_eq!(card["status"], "done");
        assert!(card["holder"].is_null());
    }
    poll_repo(&app, &[], vec![])?;
    Ok(())
}

#[test]
fn standalone_pr_sync_rechecks_legacy_completions_before_allowing_a_new_claim() -> Result<()> {
    for state in ["closed", "open", "merged"] {
        let (app, _dir) = sandbox()?;
        let a = actor("first");
        let p = json!({"card":"org/repo#27","github_state":standalone_pr("open")});
        let grant = app.claim(&p, &a, false)?;
        app.shared.lock().store.append(
            "gh:org/repo#27",
            json!({"op":"github","at":now(),"fields":{"status":"done"}}),
        )?;
        poll_repo(&app, &[27], vec![])?;
        assert_eq!(app.shared.lock().card(&p)?["status"], "done");
        poll_repo(&app, &[27], vec![standalone_pr(state)])?;
        let card = app.shared.lock().card(&p)?;
        if state == "merged" {
            assert_eq!(card["status"], "done");
            poll_repo(&app, &[], vec![])?;
            continue;
        }
        assert_eq!(card["status"], "todo");
        assert!(card["holder"].is_null());
        if state == "closed" {
            let closed = json!({"card":p["card"],"github_state":standalone_pr("closed")});
            assert_eq!(app.claim(&closed, &a, false)?["result"], "denied");
            poll_repo(&app, &[27], vec![standalone_pr("open")])?;
        }
        let renewed = app.claim(&p, &a, false)?;
        assert_eq!(renewed["result"], "granted");
        assert_ne!(renewed["generation"], grant["generation"]);
    }
    Ok(())
}

#[test]
fn pr_claim_by_same_session_stays_on_the_existing_issue() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let a = actor("first");
    let issue = json!({"card":"Octo/Repo#14","github_state":{"assignee":"none","state":"open"}});
    let pr = json!({"card":"Octo/Repo#27","github_state":{"kind":"pr","issue":14,"assignee":"self","state":"open"}});
    let claim = app.claim(&issue, &a, false)?;
    let result = app.claim(&pr, &a, false)?;
    assert_eq!(result["card"], claim["card"]);
    assert_eq!(result["generation"], claim["generation"]);
    assert_eq!(app.task("task_verify", &pr, &a, false)?["ok"], true);
    let cards = app.shared.lock().store.cards()?;
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["status"], "review");
    Ok(())
}

#[test]
fn linking_a_pr_respects_the_holder_of_each_closing_issue() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let (a, b) = (actor("first"), actor("second"));
    let issue = |n| json!({"card":format!("Org/Repo#{n}"), "github_state":authored(n)});
    for (n, holder) in [(14, &a), (15, &b), (16, &a)] {
        assert_eq!(app.claim(&issue(n), holder, false)?["result"], "granted");
    }
    let link = |n| json!({"card":format!("org/repo#{n}"),"generation":1,"pr":27,"note":"Linked"});
    assert_eq!(app.task("task_update", &link(14), &a, false)?["ok"], true);
    let before = app.shared.lock().card(&link(15))?;
    let pr = json!({"card":"Org/Repo#27","github_state":{"kind":"pr","issue":15,"assignee":"none","state":"open"}});
    let denied = app.claim(&pr, &b, false)?;
    assert_eq!(denied["result"], "denied");
    assert_eq!(app.task("task_update", &link(15), &b, false)?, denied);
    assert_eq!(app.shared.lock().card(&link(15))?, before);
    assert_eq!(app.task("task_update", &link(16), &a, false)?["ok"], true);
    for n in [14, 16] {
        assert_eq!(app.shared.lock().card(&link(n))?["pr"], 27);
    }
    Ok(())
}

#[test]
fn linking_a_pr_respects_pending_votes_in_the_same_repository() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let (a, b) = (actor("first"), actor("second"));
    let issue = json!({"card":"Org/Repo#15","github_state":authored(15)});
    let mut link = app.claim(&issue, &b, false)?;
    link["pr"] = json!(27);
    let proposal = |repo, holder: &Value| {
        json!({
            "card":format!("gh:{repo}#14"),"pr_id":format!("gh:{repo}#27"),"holder":holder
        })
    };
    let pending = proposal("org/repo", &a);
    assert!(app.shared.lock().ballots.begin(&pending)?.is_none());
    let before = app.shared.lock().card(&link)?;
    let blocked = app.task("task_update", &link, &b, false)?;
    assert_eq!(blocked["result"], "denied");
    assert_eq!(blocked["holder"], a);
    assert_eq!(app.shared.lock().card(&link)?, before);
    app.shared.lock().ballots.finish("gh:org/repo#14");
    for other in [proposal("org/other", &a), proposal("org/repo", &b)] {
        assert!(app.shared.lock().ballots.begin(&other)?.is_none());
    }
    assert_eq!(app.task("task_update", &link, &b, false)?["ok"], true);
    Ok(())
}

#[test]
fn hook_reads_only_requests_and_conflicts_and_matches_the_board() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let mut s = app.shared.lock();
    let alice = actor("alice");
    let bob = actor("bob");
    let check = |s: &mut State, actor: &Value, expected: usize| -> Result<()> {
        let before = s.snapshot_reads;
        let start = json!({"event":"SessionStart"});
        let hook = s.hook(&start, actor, Utc::now())?;
        assert_eq!(
            s.snapshot_reads, before,
            "hook must not read the full board"
        );
        // Compare with every visible card, including those beyond the first page.
        let cards: Vec<_> = s
            .store
            .cards()?
            .into_iter()
            .filter_map(|c| visible(c, actor))
            .collect();
        let ids: Vec<_> = cards
            .iter()
            .filter(|c| {
                c["kind"] == "request"
                    && c["approved"] == true
                    && c["status"] == "todo"
                    && addressed(&c["to"], actor)
            })
            .map(|c| &c["id"])
            .collect();
        assert_eq!(ids.len(), expected);
        assert_eq!(hook["requests"], json!(ids));
        assert_eq!(
            hook["conflict"],
            cards.iter().any(|c| peglane_core::in_conflict(c, actor))
        );
        let next = s.hook(&json!({"event":"UserPromptSubmit"}), actor, Utc::now())?;
        assert_eq!(next["requests"], json!([]));
        assert_eq!(next["conflict"], hook["conflict"]);
        Ok(())
    };
    check(&mut s, &alice, 0)?;
    s.store.append_many((1..=300).map(|n| {
        (
            format!("gh:org/other#{n}"),
            json!({"op":"github","fields":sync::github_fields("org/other", n, &authored(n))}),
        )
    }))?;
    check(&mut s, &alice, 0)?;
    for (id, holder) in [("gh:org/repo#1", &alice), ("gh:org/repo#2", &bob)] {
        let stamp = s.store.stamp();
        s.store.append(
            id,
            json!({"op":"claim","stamp":stamp,"base":0,"holder":holder,
            "fields":{"kind":"issue","repo":"org/repo","pr":23}}),
        )?;
    }
    for (id, to) in [("R1", "any"), ("R2", "elsewhere")] {
        s.store.append(
            id,
            json!({"op":"create","fields":{"kind":"request","to":{"node":to},"approved":true}}),
        )?;
    }
    for who in [&alice, &bob] {
        assert!(peglane_core::in_conflict(
            &s.store
                .get(if who == &alice {
                    "gh:org/repo#1"
                } else {
                    "gh:org/repo#2"
                })?
                .unwrap(),
            who
        ));
        check(&mut s, who, 1)?;
        check(&mut s, who, 1)?;
    }
    check(&mut s, &actor("unrelated"), 1)?;
    Ok(())
}

#[test]
fn refresh_reads_are_pinned_before_concurrent_writes() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let (monitored, manual) = {
        let mut state = app.shared.lock();
        let fields = sync::github_fields("org/repo", 1, &authored(1));
        state.store.append(
            "gh:org/repo#1",
            json!({"op":"github","fields":fields,"at":now()}),
        )?;
        (state.store.board_snapshot()?, state.store.board_snapshot()?)
    };
    // Both reads still refer to the state before this write.
    app.shared.request_lock("task_verify")?.store.append(
        "gh:org/repo#1",
        json!({"op":"github","fields":{"status":"done"},"at":now()}),
    )?;
    assert_eq!(monitored.monitored_cards("org/repo")?[0]["status"], "todo");
    assert_eq!(manual.issue_refresh_candidates()?[0]["status"], "todo");
    assert!(
        app.shared
            .lock()
            .store
            .issue_refresh_candidates()?
            .is_empty()
    );
    Ok(())
}

#[test]
fn repo_snapshots_keep_feed_visibility_and_refresh_preserves_concurrent_claims() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let who = actor("owner");
    let filtered = || -> Result<Value> {
        let params = json!({"repo":"ORG/Repo"});
        Ok(app.snapshot("board_list", &params, &who)?["cards"].take())
    };
    app.refresh_created(|| Ok(("octo".into(), vec![authored(7)])))?;
    assert_eq!(filtered()?.as_array().unwrap().len(), 1);
    app.refresh_created(|| Ok(("other".into(), vec![])))?;
    assert_eq!(filtered()?, json!([]));
    app.refresh_repo("org/repo", |numbers| {
        assert_eq!(numbers, [7]);
        let claim = json!({"card":"org/repo#9","github_state":authored(9)});
        assert_eq!(app.claim(&claim, &who, false)?["result"], "granted");
        Ok(vec![authored(7), authored(9)])
    })?;
    let cards = filtered()?;
    assert_eq!(cards.as_array().unwrap().len(), 2);
    assert_eq!(cards[1]["holder"]["session"], "owner");
    Ok(())
}

#[test]
fn pr_aliases_follow_unheld_links_in_id_order_and_prefer_direct_cards() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let mut s = app.shared.lock();
    let pr = "gh:org/fork#7";
    for id in ["gh:org/repo#2", "gh:org/repo#1"] {
        s.store.append(
            id,
            json!({"op":"github","fields":{
                "kind":"issue","repo":"org/repo","pr_repo":"Org/Fork","pr":7
            }}),
        )?;
    }
    assert_eq!(s.lookup(pr)?["id"], "gh:org/repo#1");
    assert!(s.lookup("gh:org/repo#7")?.is_null());
    assert!(tasks::pr_blocker(&s, pr, "", &actor("other"))?.is_none());
    s.store
        .append("gh:org/repo#1", json!({"op":"patch","fields":{"pr":null}}))?;
    assert_eq!(s.lookup(pr)?["id"], "gh:org/repo#2");
    s.store.append(
        pr,
        json!({"op":"github","fields":{"kind":"pr","repo":"org/fork"}}),
    )?;
    assert_eq!(s.lookup(pr)?["id"], pr);
    Ok(())
}

#[test]
fn holder_presence_matches_detail_order_and_is_scoped_to_each_response() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let mut local = actor("shared");
    local["pid"] = json!(17);
    let mut other = local.clone();
    other["session"] = json!("different");
    other["run_id"] = json!("other");
    let mut remote = local.clone();
    remote["node_id"] = json!("two");
    let mut absent = remote.clone();
    absent["provider"] = json!("claude-code");
    for (i, holder) in [&local, &other, &remote, &absent].into_iter().enumerate() {
        let n = i as u64 + 1;
        let p = json!({"card":format!("org/repo#{n}"),"github_state":authored(n)});
        assert_eq!(app.claim(&p, holder, false)?["result"], "granted");
    }
    let mut state = app.shared.lock();
    for (holder, run, branch) in [
        (&local, "b", "second"),
        (&local, "a", "first"),
        (&other, "c", "other"),
    ] {
        let mut session = holder.clone();
        session["run_id"] = json!(run);
        session["branch"] = json!(branch);
        state.sessions.restore(&session);
    }
    let mut first = remote.clone();
    first["branch"] = json!("remote");
    first["state"] = json!("waiting");
    let mut second = remote.clone();
    second["branch"] = json!("later");
    state.remote.insert("two".into(), vec![first, second]);
    // A different peer cannot provide presence for another PC.
    state.remote.insert("three".into(), vec![absent]);
    let check = |state: &mut State, online: bool| -> Result<Value> {
        let peers = ["three", "two"].map(|id| Peer {
            node_id: id.into(),
            name: id.into(),
            emoji: String::new(),
            address: String::new(),
            online: id == "three" || online,
        });
        let response = state.desktop_at(&json!({}), &peers, Utc::now())?;
        let request = json!({"cards_version":response["cards_version"]});
        let cached = state.desktop_at(&request, &peers, Utc::now())?;
        assert!(cached.get("cards").is_none());
        let cards = &response["cards"];
        assert_eq!(cards.as_array().unwrap().len(), 4);
        for c in cards.as_array().unwrap() {
            let mut detail = state.lookup(c["id"].as_str().unwrap())?;
            state.decorate(&mut detail, &peers);
            assert_eq!(c["holder"], detail["holder"]);
        }
        assert_eq!(cards[0]["holder"]["branch"], "first");
        assert_eq!(cards[1]["holder"]["branch"], "other");
        assert_eq!(
            cards[2]["holder"]["state"],
            if online { "waiting" } else { "offline" }
        );
        assert_eq!(
            cards[3]["holder"]["state"],
            if online { "interrupted" } else { "offline" }
        );
        Ok(cards[2]["holder"]["branch"].clone())
    };
    assert_eq!(check(&mut state, true)?, "remote");
    check(&mut state, false)?;
    state.remote.get_mut("two").unwrap()[0]["branch"] = json!("updated");
    assert_eq!(check(&mut state, true)?, "updated");
    Ok(())
}

#[test]
fn board_summaries_count_attachments_only_after_handoff_visibility() -> Result<()> {
    let (app, dir) = sandbox()?;
    let (owner, viewer) = (actor("owner"), actor("viewer"));
    let args = json!({"card":"org/repo#1","github_state":authored(1)});
    let grant = app.claim(&args, &owner, false)?;
    let file = dir.path().join("sample");
    fs::write(&file, "sample")?;
    app.task(
        "task_handoff",
        &json!({"card":grant["card"],"note":"pending","to":{}}),
        &owner,
        false,
    )?;
    app.task(
        "attachment_add",
        &json!({"card":grant["card"],"path":file}),
        &owner,
        false,
    )?;
    let summary = |actor| -> Result<Value> {
        Ok(app.snapshot("board_list", &json!({}), actor)?["cards"][0].take())
    };
    assert_eq!(summary(&owner)?["attachment_count"], 1);
    let pending = summary(&viewer)?;
    assert_eq!(pending["attachment_count"], 0);
    assert!(pending.get("handoff").is_none());
    assert!(pending.get("attachments").is_none());
    let c = app.shared.lock().card(&args)?;
    app.task(
        "approve",
        &json!({"card":grant["card"],"owner":c["stamp"],"approval_hash":c["approval_hash"]}),
        &owner,
        true,
    )?;
    assert_eq!(summary(&viewer)?["attachment_count"], 1);
    Ok(())
}

#[test]
fn board_pages_count_only_visible_cards_and_keep_details_out_of_the_list() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let owner = actor("owner");
    let other = actor("other");
    let list = |args: Value| app.snapshot("board_list", &args, &owner);
    let id = "gh:org/repo#1";
    let claim = app.claim(
        &json!({"card":id,"github_state":authored(1)}),
        &owner,
        false,
    )?;
    app.task(
        "task_update",
        &json!({"card":id,"note":"details only"}),
        &owner,
        false,
    )?;
    app.create(&json!({"title":"private","to":{}}), &other, false)?;
    {
        let mut state = app.shared.lock();
        for (id, status) in [("R1", "done"), ("R2", "todo"), ("R3", "todo")] {
            state.store.append(
                id,
                json!({"op":"create","at":now(),
                "fields":{"kind":"request","title":id,"status":status,"approved":true}}),
            )?;
        }
    }
    let first = list(json!({"limit":2}))?;
    assert_eq!(
        first["counts"],
        json!({"done":1,"doing":1,"todo":2,"review":0})
    );
    assert_eq!(first["cards"].as_array().unwrap().len(), 2);
    assert_eq!(first["next_after"], "R3");
    let last = list(json!({"limit":2,"after":first["next_after"]}))?;
    assert_eq!(last["counts"], first["counts"]);
    assert!(last.get("next_after").is_none());
    let card = &last["cards"][0];
    assert_eq!(card["id"], id);
    assert_eq!(card["mine"], true);
    assert_eq!(card["holder"]["session"], "owner");
    assert_eq!(card["generation"], claim["generation"]);
    assert!(card["conflict"].is_boolean());
    assert!(card["holder"].get("cwd").is_none());
    for field in ["body", "thread", "attachments", "previous"] {
        assert!(card.get(field).is_none());
    }
    let detail = app.task("task_get", &json!({"card":id}), &owner, false)?;
    let entries = detail["card"]["thread"].as_array().unwrap();
    assert_eq!(entries.last().unwrap()["note"], "details only");
    assert_eq!(card["thread_count"], entries.len());
    assert_eq!(list(json!({"column":"done"}))?["cards"][0]["id"], "R1");
    assert_eq!(board(&app)?.len(), 5);
    for bad in [json!({"limit":0}), json!({"limit":101}), json!({"after":7})] {
        assert!(list(bad).is_err());
    }
    Ok(())
}

#[test]
fn default_pages_match_full_visibility_without_decoding_every_completion() -> Result<()> {
    let (app, _dir) = sandbox()?;
    let owner = actor("owner");
    let other = actor("other");
    app.create(&json!({"title":"private","to":{}}), &other, false)?;
    app.refresh_created(|| Ok(("octo".into(), vec![authored(7)])))?;
    let now = Utc::now();
    {
        let mut state = app.shared.lock();
        for (id, holder) in [("gh:org/repo#1", &owner), ("gh:org/repo#2", &other)] {
            let stamp = state.store.stamp();
            state.store.append(
                id,
                json!({"op":"claim","stamp":stamp,"base":0,"holder":holder,
                "fields":{"kind":"issue","repo":"org/repo","pr":23}}),
            )?;
        }
        for (id, time) in [
            (
                "Rold",
                Some(now - DONE_RETENTION - chrono::Duration::seconds(1)),
            ),
            ("Rexact", Some(now - DONE_RETENTION)),
            ("Rlegacy", None),
        ] {
            state.store.append(
                id,
                json!({"op":"create","at":time.map(|t|t.to_rfc3339()),
                "fields":{"kind":"issue","status":"done"}}),
            )?;
        }
        state.store.append_many((0..35).map(|i| (format!("R{i:03}"),
            json!({"op":"create","at":now.to_rfc3339(),"fields":{"kind":"request","status":"todo"}}))))?;
    }
    let check = |viewer: &Value| -> Result<usize> {
        let mut state = app.shared.lock();
        let stored = state.store.cards()?;
        let feeds = sync::created_feeds(&stored, "one");
        let mut after = None;
        let mut decoded = 0;
        let mut conflicts = 0;
        loop {
            let mut p = json!({"limit":4});
            if let Some(id) = after.take() {
                p["after"] = id;
            }
            let mut reference = BoardPage::new(&p)?;
            let mut cards = vec![];
            for card in &stored {
                if !retained(card, &feeds, now, None) {
                    continue;
                }
                if let Some(mut c) = visible(card.clone(), viewer)
                    && reference.includes(&c, cards.len())
                {
                    state.decorate(&mut c, &[]);
                    c["mine"] = json!(same(viewer, &c["holder"]));
                    cards.push(list_card(c));
                }
            }
            let prepare =
                |state: &mut State| state.prepare_board("board_list", &p, viewer, &[], now);
            let (reader, mut data) = prepare(&mut state)?.data.unwrap();
            decoded += data.candidates(reader)?.len();
            let (result, _) = prepare(&mut state)?.read(None)?;
            assert_eq!(result["cards"], json!(cards));
            assert_eq!(result["counts"], reference.counts);
            let next = reference.more.then(|| cards.last().unwrap()["id"].clone());
            assert_eq!(result.get("next_after"), next.as_ref());
            conflicts += cards.iter().filter(|c| c["pr_conflict"] == true).count();
            if next.is_none() {
                break;
            }
            after = next;
        }
        assert_eq!(conflicts, 2);
        Ok(decoded)
    };
    let before = check(&owner)?;
    app.shared.lock().store.append_many((0..500).map(|i| {
        (
            format!("RD{i:03}"),
            json!({"op":"create","at":now.to_rfc3339(),"fields":{"kind":"issue","status":"done"}}),
        )
    }))?;
    assert_eq!(check(&owner)?, before);
    check(&other)?;
    app.refresh_created(|| Ok(("other".into(), vec![])))?;
    check(&owner)?;
    Ok(())
}

#[test]
fn pinned_board_allows_verification_and_keeps_one_revision() -> Result<()> {
    for method in ["board_list", "snapshot"] {
        let (app, _dir) = sandbox()?;
        let owner = actor("owner");
        let id = "gh:org/repo#1";
        let claim = app.claim(
            &json!({"card":id,"github_state":authored(1)}),
            &owner,
            false,
        )?;
        let args = json!({"card":id,"generation":claim["generation"]});
        let other = actor("other");
        let before = app.snapshot(method, &json!({}), &other)?;
        let old = thread::scope(|scope| -> Result<Value> {
            let (pinned, ready) = std::sync::mpsc::channel();
            let (resume, wait) = std::sync::mpsc::channel();
            let a = &app;
            let viewer = &other;
            let reader = scope.spawn(move || {
                a.snapshot_with(method, &json!({}), viewer, &StatusTrace::default(), || {
                    pinned.send(()).unwrap();
                    let _ = wait.recv_timeout(Duration::from_secs(15));
                })
            });
            ready.recv_timeout(Duration::from_secs(15))?;
            assert_eq!(app.snapshot("whoami", &json!({}), &owner)?["ok"], true);
            assert_eq!(app.task("task_verify", &args, &owner, false)?["ok"], true);
            {
                let mut state = app.shared.lock();
                state
                    .store
                    .append(id, json!({"op":"patch","fields":{"title":"changed"}}))?;
                state.store.append(
                    "R2",
                    json!({"op":"create","fields":{
                    "title":"added","kind":"request","approved":true,"status":"todo"}}),
                )?;
                state.sessions.restore(&owner);
            }
            resume.send(())?;
            reader.join().unwrap()
        })?;
        assert_eq!(old["cards"], before["cards"]);
        assert_eq!(old["cards"][0]["holder"]["session"], "owner");
        let new = app.snapshot(
            method,
            &json!({"cards_version":old["cards_version"]}),
            &other,
        )?;
        assert_eq!(new["cards"].as_array().unwrap().len(), 2);
        assert_eq!(new["cards"][1]["title"], "changed");
        assert_eq!(new["cards"][1]["holder"]["state"], "active");
    }
    Ok(())
}
