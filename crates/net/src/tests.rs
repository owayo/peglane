use super::*;
use serde_json::json;
use std::sync::atomic::AtomicUsize;
use tempfile::{TempDir, tempdir};

#[derive(Default)]
struct TestHandler {
    outgoing: Mutex<Value>,
    incoming: Mutex<Value>,
    votes: AtomicUsize,
}

impl Handler for TestHandler {
    fn summary(&self) -> Value {
        json!({"highest": 1})
    }

    fn delta(&self, summary: Value) -> Result<Value> {
        ensure!(summary["highest"] == 1);
        Ok(self.outgoing.lock().unwrap().clone())
    }

    fn apply(&self, node_id: &str, delta: Value) -> Result<()> {
        *self.incoming.lock().unwrap() = json!([node_id, delta]);
        Ok(())
    }

    fn vote(&self, request: Value) -> Result<Value> {
        self.votes.fetch_add(1, Ordering::Relaxed);
        Ok(json!({"against":request}))
    }
}

fn config(home: &TempDir, name: &str, peer: Option<&Network>) -> Config {
    Config {
        node_id: name.to_owned(),
        name: name.to_owned(),
        emoji: String::new(),
        group_key: "9b".repeat(32),
        port: 0,
        discovery: false,
        manual_peers: peer
            .map(|p| format!("127.0.0.1:{}", p.port()))
            .into_iter()
            .collect(),
        objects: home.path().join(name),
        max_bytes: 256 * 1024,
    }
}

fn wait_for(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for peer state"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn catch_up_requires_contiguous_progress_and_outstanding_events() {
    let before = json!({"a":1, "local":4});
    let target = json!({"a":257, "b":4, "local":3});
    // Duplicates, gaps and unrelated local writes never trigger a retry.
    assert!(!progress_with_backlog(&before, &target, &before));
    assert!(!progress_with_backlog(
        &before,
        &target,
        &json!({"a":1,"local":5})
    ));
    // Closing a gap can advance the cursor past the current batch, or just
    // finish the first origin and leave a different one still outstanding.
    assert!(progress_with_backlog(&before, &target, &json!({"a":257})));
    assert!(progress_with_backlog(
        &before,
        &target,
        &json!({"a":258,"b":2,"local":4})
    ));
    assert!(!progress_with_backlog(
        &before,
        &target,
        &json!({"a":258,"b":5,"local":4})
    ));
}

// Model two different limits. One side fills a batch, the other can send
// just one large event. No local changes or extra notifications drive sync.
struct Batched {
    name: &'static str,
    batch: usize,
    incoming: AtomicUsize,
}

impl Handler for Batched {
    fn summary(&self) -> Value {
        let other = if self.name == "a" { "b" } else { "a" };
        json!({(self.name): self.batch * 7, (other): self.incoming.load(Ordering::Acquire)})
    }

    fn delta(&self, summary: Value) -> Result<Value> {
        let from = summary[self.name].as_u64().unwrap() as usize;
        Ok(json!((from + self.batch).min(self.batch * 7)))
    }

    fn apply(&self, _node_id: &str, delta: Value) -> Result<()> {
        self.incoming
            .fetch_max(delta.as_u64().unwrap() as usize, Ordering::Release);
        Ok(())
    }

    fn vote(&self, request: Value) -> Result<Value> {
        Ok(request)
    }
}

#[test]
fn both_directions_catch_up_without_notifications_and_votes_still_work() -> Result<()> {
    let home = tempdir()?;
    let a = Arc::new(Batched {
        name: "a",
        batch: 256,
        incoming: AtomicUsize::new(0),
    });
    let b = Arc::new(Batched {
        name: "b",
        batch: 1,
        incoming: AtomicUsize::new(0),
    });
    let left = Network::start(config(&home, "a", None), a.clone())?;
    let right = Network::start(config(&home, "b", Some(&left)), b.clone())?;
    wait_for(|| a.incoming.load(Ordering::Acquire) > 0);
    assert_eq!(left.vote(json!("pending"))[0].1, Some(json!("pending")));
    wait_for(|| a.summary() == b.summary());
    assert_eq!(a.summary(), json!({"a":1792,"b":7}));
    let peer = right.peers().pop().unwrap();
    right.set_paused(true);
    assert!(
        right
            .runtime
            .apply_sync(&peer, &b.summary(), &json!({"a":3072}), json!(2048))
            .is_err()
    );
    assert_eq!(a.summary(), b.summary());
    Ok(())
}

#[test]
fn concurrent_fetches_share_only_the_same_object_and_retry_after_completion() {
    let fetches = Fetches::default();
    let attempts = AtomicUsize::new(0);
    for online in [false, true] {
        let fetch = || {
            fetches.run("object", 4, || {
                attempts.fetch_add(1, Ordering::Relaxed);
                // The registry and both callers now hold the same in-flight result.
                wait_for(|| {
                    let active = fetches.active.lock().unwrap();
                    Arc::strong_count(&active[&("object".to_owned(), 4)]) == 3
                });
                ensure!(online, "offline");
                Ok(())
            })
        };
        thread::scope(|scope| {
            let prefetch = scope.spawn(fetch);
            let selected = fetch();
            for result in [selected, prefetch.join().unwrap()] {
                if online {
                    result.unwrap();
                } else {
                    assert_eq!(result.unwrap_err().to_string(), "offline");
                }
            }
        });
        assert!(fetches.active.lock().unwrap().is_empty());
    }
    assert_eq!(attempts.load(Ordering::Relaxed), 2);
}

#[test]
fn fetch_key_includes_both_hash_and_size() {
    let fetches = Fetches::default();
    let (started, ready) = mpsc::channel();
    let (release, finish) = mpsc::channel();
    thread::scope(|scope| {
        let pending = &fetches;
        let first = scope.spawn(move || {
            pending.run("object", 4, || {
                started.send(()).unwrap();
                finish.recv_timeout(Duration::from_secs(10)).unwrap();
                bail!("wrong object")
            })
        });
        ready.recv().unwrap();
        fetches.run("object", 5, || Ok(())).unwrap();
        fetches.run("other", 4, || Ok(())).unwrap();
        release.send(()).unwrap();
        assert!(first.join().unwrap().is_err());
    });
}

#[test]
fn sync_votes_objects_and_offline_names() -> Result<()> {
    let home = tempdir()?;
    let a = Arc::new(TestHandler::default());
    let b = Arc::new(TestHandler::default());
    *a.outgoing.lock().unwrap() = json!({"card":"gh:x/y#1"});
    *b.outgoing.lock().unwrap() = json!("a".repeat(90_000));
    let win_cfg = config(&home, "Win", None);
    let win = Network::start(win_cfg.clone(), a.clone())?;
    let mut mac_cfg = config(&home, "Mac", Some(&win));
    mac_cfg.emoji = "👩🏽‍💻".into();
    let mac = Network::start(mac_cfg, b.clone())?;
    wait_for(|| {
        b.incoming.lock().unwrap()[1]["card"] == "gh:x/y#1"
            && a.incoming.lock().unwrap()[1]
                .as_str()
                .is_some_and(|s| s.len() == 90_000)
    });
    assert_eq!(win.peers()[0].name, "Mac");
    assert_eq!(win.peers()[0].emoji, "👩🏽‍💻");
    assert!(win.forget_peer("Mac").is_err());
    let replies = win.vote(json!("claim"));
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].1, Some(json!({"against":"claim"})));
    assert_eq!(b.votes.load(Ordering::Relaxed), 1);

    let data = vec![99; 180_000];
    let hash = blake3::hash(&data).to_hex().to_string();
    let size = data.len() as u64;
    let source = home.path().join("Win").join(&hash);
    let dest = home.path().join("Mac").join(&hash);
    fs::write(&source, vec![0; data.len()])?;
    assert!(mac.fetch(&hash, size).is_err());
    assert!(!dest.try_exists()?);
    fs::write(&source, &data)?;
    assert!(mac.fetch(&hash, size - 1).is_err());
    assert!(mac.fetch(&hash, 256 * 1024 + 1).is_err());
    assert!(mac.fetch("../.peers.json", 0).is_err());
    mac.fetch(&hash, size)?;
    assert_eq!(fs::read(&dest)?, data);

    win.set_paused(true);
    assert!(win.forget_peer("Mac").is_err());
    *a.outgoing.lock().unwrap() = json!("updated");
    assert_eq!(win.vote(json!({}))[0].1, None);
    win.set_paused(false);
    win.notify();
    wait_for(|| b.incoming.lock().unwrap()[1] == "updated");
    mac.shutdown();
    win.shutdown();
    let rebooted = Network::start(win_cfg.clone(), a.clone())?;
    assert_eq!(rebooted.peers()[0].name, "Mac");
    assert_eq!(rebooted.peers()[0].emoji, "👩🏽‍💻");
    assert!(!rebooted.peers()[0].online);
    let mut new_group = win_cfg;
    new_group.group_key = new_key()?;
    assert!(Network::start(new_group, a)?.peers().is_empty());
    Ok(())
}

#[test]
fn forgetting_a_peer_preserves_manual_votes_and_survives_save_errors() -> Result<()> {
    let home = tempdir()?;
    let handler = Arc::new(TestHandler::default());
    let local = config(&home, "Desk", None);
    let desk = Network::start(local.clone(), handler.clone())?;
    let laptop = Network::start(config(&home, "Laptop", Some(&desk)), handler.clone())?;
    wait_for(|| !desk.peers().is_empty());
    let address = desk.peers()[0].address.clone();
    laptop.shutdown();
    desk.shutdown();

    let mut manual = local.clone();
    manual.manual_peers.push(address);
    let desk = Network::start(manual, handler.clone())?;
    assert!(desk.forget_peer("Laptop").is_err());
    assert_eq!(desk.peers()[0].node_id, "Laptop");
    desk.shutdown();

    let desk = Network::start(local.clone(), handler)?;
    let cache = local.objects.join(".peers.json");
    fs::remove_file(&cache)?;
    fs::create_dir(&cache)?;
    assert!(desk.forget_peer("Laptop").is_err());
    assert_eq!(desk.peers()[0].node_id, "Laptop");
    fs::remove_dir(cache)?;
    desk.forget_peer("Laptop")?;
    assert!(desk.peers().is_empty());
    assert!(desk.forget_peer("Laptop").is_err());
    Ok(())
}

#[test]
fn a_failed_manual_sync_does_not_exclude_the_address_from_claim_votes() -> Result<()> {
    let home = tempdir()?;
    let server = Arc::new(TestHandler::default());
    let mac = Network::start(config(&home, "Mac", None), server.clone())?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?.to_string();
    let mut cfg = config(&home, "Win", Some(&mac));
    cfg.manual_peers.push(address.clone());
    let win = Network::start(cfg, Arc::new(TestHandler::default()))?;
    // Drop the first probe before it can complete the handshake.
    wait_for(|| listener.accept().is_ok());
    wait_for(|| win.peers().iter().any(|p| p.name == "Mac" && p.online));
    let answers = thread::scope(|scope| {
        let vote = scope.spawn(|| win.vote(json!("claim")));
        wait_for(|| listener.accept().is_ok());
        vote.join().unwrap()
    });
    assert_eq!(answers.len(), 2);
    assert!(
        answers
            .iter()
            .any(|(p, answer)| { p.name == "Mac" && *answer == Some(json!({"against":"claim"})) })
    );
    assert!(
        answers
            .iter()
            .any(|(p, answer)| { p.address == address && !p.online && answer.is_none() })
    );
    assert_eq!(server.votes.load(Ordering::Relaxed), 1);
    Ok(())
}

#[test]
fn mismatched_keys_and_duplicate_nodes_never_receive_votes() -> Result<()> {
    let home = tempdir()?;
    let server = Arc::new(TestHandler::default());
    let win = Network::start(config(&home, "Win", None), server.clone())?;
    let mut cfg = config(&home, "Mac", Some(&win));
    cfg.group_key = new_key()?;
    let mac = Network::start(cfg, Arc::new(TestHandler::default()))?;
    assert_eq!(mac.vote(json!("claim"))[0].1, None);
    assert!(win.peers().is_empty());
    let mut cfg = config(&home, "Duplicate", Some(&win));
    cfg.node_id = "Win".into();
    let duplicate = Network::start(cfg, Arc::new(TestHandler::default()))?;
    assert_eq!(duplicate.vote(json!("claim"))[0].1, None);
    wait_for(|| !duplicate.warnings().is_empty() && !win.warnings().is_empty());
    win.set_paused(false);
    assert!(win.runtime.check_active().is_err());
    assert!(duplicate.runtime.check_active().is_err());
    assert_eq!(server.votes.load(Ordering::Relaxed), 0);
    assert_eq!(*server.incoming.lock().unwrap(), Value::Null);
    Ok(())
}

#[test]
fn protocol_and_clock_warnings() -> Result<()> {
    let home = tempdir()?;
    let win = Network::start(config(&home, "Win", None), Arc::new(TestHandler::default()))?;
    let mut remote = Hello {
        version: VERSION + 1,
        node_id: "mac".into(),
        name: "Mac".into(),
        emoji: String::new(),
        port: PORT,
        instance: new_key()?,
        timestamp: now() - 301,
    };
    let local = &win.runtime;
    let mut peers = win.runtime.peers.lock().unwrap();
    assert!(
        peers
            .register(local, remote.clone(), Ipv4Addr::LOCALHOST)
            .is_err()
    );
    assert!(peers.warnings()[0].contains("Update Peglane"));
    remote.version = VERSION;
    peers.register(local, remote.clone(), Ipv4Addr::LOCALHOST)?;
    assert!(peers.warnings()[0].contains("Clock skew"));
    remote.timestamp = now();
    peers.register(local, remote, Ipv4Addr::LOCALHOST)?;
    assert!(peers.warnings().is_empty());
    Ok(())
}

#[test]
fn old_peers_and_compound_emoji_are_supported() -> Result<()> {
    let hello: Hello = serde_json::from_value(json!({
        "version": VERSION, "node_id": "mac", "name": "Mac", "port": PORT,
        "instance": "fixture", "timestamp": 1
    }))?;
    assert_eq!(hello.emoji, "");
    assert!(serde_json::to_value(hello)?.get("emoji").is_none());
    for emoji in ["", "🐈", "🇯🇵", "👩🏽‍💻"] {
        assert!(valid_emoji(emoji));
    }
    for invalid in ["PC", "🐈🐕", "🥽\n", "\u{202e}"] {
        assert!(!valid_emoji(invalid));
    }
    Ok(())
}

#[test]
fn only_private_endpoints() {
    for address in [
        "10.2.3.4",
        "127.0.0.1:8888",
        "192.168.0.9",
        "172.31.0.1",
        "100.64.0.2",
        "100.127.255.254",
    ] {
        assert!(endpoint(address).is_ok(), "{address}");
    }
    for address in [
        "0.0.0.0",
        "8.8.8.8",
        "172.32.0.2",
        "100.128.0.1",
        "example.org",
        "10.0.0.1:0",
    ] {
        assert!(endpoint(address).is_err(), "{address}");
    }
}
