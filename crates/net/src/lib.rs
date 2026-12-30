//! Blocking, peer-to-peer synchronization. The daemon supplies snapshots and
//! applies deltas. No network lock is held across calls to the daemon.

mod discovery;
mod peers;
#[cfg(test)]
mod tests;
mod wire;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, File},
    net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use peers::Peers;
use wire::Channel;

pub const PORT: u16 = 43762;
const VERSION: u32 = 1;
const MAX_PEERS: usize = 64;
const VOTE_TIMEOUT: Duration = Duration::from_secs(2);
const IO_TIMEOUT: Duration = Duration::from_secs(12);
const INTERVAL: Duration = Duration::from_secs(4);

pub fn new_key() -> Result<String> {
    let mut key = [0; 32];
    getrandom::fill(&mut key)?;
    Ok(blake3::Hash::from_bytes(key).to_hex().to_string())
}

#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    pub node_id: String,
    pub name: String,
    pub emoji: String,
    pub group_key: String,
    /// TCP listening port. Zero requests an ephemeral port.
    pub port: u16,
    /// Private IPv4 literals, optionally followed by a TCP port.
    pub manual_peers: Vec<String>,
    pub discovery: bool,
    pub objects: PathBuf,
    pub max_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Peer {
    pub node_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub emoji: String,
    pub address: String,
    pub online: bool,
}

pub trait Handler: Send + Sync + 'static {
    fn summary(&self) -> Value;
    fn delta(&self, summary: Value) -> Result<Value>;
    fn apply(&self, node_id: &str, delta: Value) -> Result<()>;
    fn vote(&self, request: Value) -> Result<Value>;
}

pub struct Network {
    runtime: Arc<Runtime>,
    listener: Mutex<Option<JoinHandle<()>>>,
    fetches: Fetches,
}

type FetchResult = Arc<OnceLock<Result<(), String>>>;

#[derive(Default)]
struct Fetches {
    active: Mutex<HashMap<(String, u64), FetchResult>>,
}

impl Fetches {
    fn run(&self, hash: &str, size: u64, fetch: impl FnOnce() -> Result<()>) -> Result<()> {
        let key = (hash.to_owned(), size);
        let shared = self
            .active
            .lock()
            .unwrap()
            .entry(key.clone())
            .or_default()
            .clone();
        shared
            .get_or_init(|| {
                // Do not hold the registry lock during local verification or peer I/O.
                let result = fetch().map_err(|e| format!("{e:#}"));
                // Waiters retain this result. Later callers must check the file again.
                self.active.lock().unwrap().remove(&key);
                result
            })
            .clone()
            .map_err(anyhow::Error::msg)
    }
}

struct Runtime {
    key: [u8; 32],
    hello: Hello,
    manual: BTreeSet<SocketAddrV4>,
    objects: PathBuf,
    max_bytes: u64,
    handler: Arc<dyn Handler>,
    peers: Mutex<Peers>,
    paused: AtomicBool,
    stopped: AtomicBool,
    dirty: AtomicBool,
    wake: Option<discovery::Wake>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Hello {
    version: u32,
    node_id: String,
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    emoji: String,
    port: u16,
    instance: String,
    timestamp: u64,
}

#[derive(Serialize, Deserialize)]
enum Request {
    Sync(Value),
    Vote(Value),
    Fetch { hash: String, size: u64 },
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn valid_name(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

pub fn valid_emoji(value: &str) -> bool {
    value.is_empty() || emojis::get(value).is_some()
}

fn private(ip: Ipv4Addr) -> bool {
    // RFC 6598 is used for many private overlay VPNs.
    ip.is_private() || ip.is_loopback() || ip.is_link_local() || (u32::from(ip) >> 22 == 0x191)
}

fn endpoint(s: &str) -> Result<SocketAddrV4> {
    let address = s
        .parse::<SocketAddrV4>()
        .or_else(|_| s.parse().map(|ip| SocketAddrV4::new(ip, PORT)))?;
    ensure!(
        private(*address.ip()) && address.port() != 0,
        "expected a private IPv4 address and valid port"
    );
    Ok(address)
}

impl Network {
    pub fn start(cfg: Config, handler: Arc<dyn Handler>) -> Result<Self> {
        ensure!(
            valid_emoji(&cfg.emoji),
            "Expected one emoji or an empty value"
        );
        ensure!(
            valid_name(&cfg.name) && valid_name(&cfg.node_id),
            "invalid device name or ID"
        );
        let key = *blake3::Hash::from_hex(cfg.group_key)
            .context("expected a 64-digit hex group key")?
            .as_bytes();
        let manual: BTreeSet<_> = cfg
            .manual_peers
            .iter()
            .map(|s| endpoint(s))
            .collect::<Result<_>>()?;
        ensure!(manual.len() <= MAX_PEERS, "too many manual peers");
        fs::create_dir_all(&cfg.objects)?;
        let tcp =
            TcpListener::bind((Ipv4Addr::UNSPECIFIED, cfg.port)).context("Peglane TCP listener")?;
        tcp.set_nonblocking(true)?;
        let hello = Hello {
            version: VERSION,
            node_id: cfg.node_id,
            name: cfg.name,
            emoji: cfg.emoji,
            port: tcp.local_addr()?.port(),
            instance: new_key()?,
            timestamp: 0,
        };
        let mut peers = Peers::load(&cfg.objects, &hello.node_id, &key);
        let udp = if cfg.discovery {
            discovery::bind()
                .map_err(|e| peers.warn(format!("UDP discovery unavailable: {e}")))
                .ok()
        } else {
            None
        };
        let runtime = Arc::new(Runtime {
            key,
            hello,
            manual,
            objects: cfg.objects,
            max_bytes: cfg.max_bytes,
            handler,
            peers: Mutex::new(peers),
            paused: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            dirty: AtomicBool::new(true),
            wake: discovery::Wake::new().ok(),
        });
        let shared = runtime.clone();
        let listener = thread::Builder::new()
            .name("peglane-net".into())
            .spawn(move || discovery::listen(shared, tcp, udp))?;
        Ok(Self {
            runtime,
            listener: Mutex::new(Some(listener)),
            fetches: Fetches::default(),
        })
    }

    pub fn port(&self) -> u16 {
        self.runtime.hello.port
    }

    pub fn peers(&self) -> Vec<Peer> {
        self.runtime.peers.lock().unwrap().list(&self.runtime)
    }

    /// Stop polling and voting with a retired peer on this computer.
    /// A new authenticated handshake registers it again.
    pub fn forget_peer(&self, node_id: &str) -> Result<()> {
        self.runtime
            .peers
            .lock()
            .unwrap()
            .forget(&self.runtime, node_id)
    }

    pub fn warnings(&self) -> Vec<String> {
        self.runtime.peers.lock().unwrap().warnings()
    }

    /// Send local changes immediately. Multiple updates coalesce into one round.
    pub fn notify(&self) {
        self.runtime.dirty.store(true, Ordering::Release);
        if let Some(handle) = self.listener.lock().unwrap().as_ref() {
            self.wake_listener(handle);
        }
    }

    fn wake_listener(&self, handle: &JoinHandle<()>) {
        // Unpark the fallback path as well as signalling the socket wait.
        handle.thread().unpark();
        if let Some(wake) = &self.runtime.wake {
            wake.signal();
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.runtime.paused.store(paused, Ordering::Release);
        self.notify();
    }

    pub fn shutdown(&self) {
        self.runtime.stopped.store(true, Ordering::Release);
        if let Some(handle) = self.listener.lock().unwrap().take() {
            self.wake_listener(&handle);
            let _ = handle.join();
        }
    }

    /// All peers share one deadline, even when several machines are asleep.
    /// Missing replies remain visible so callers can report unconfirmed names.
    pub fn vote(&self, request: Value) -> Vec<(Peer, Option<Value>)> {
        let deadline = Instant::now() + VOTE_TIMEOUT;
        let mut replies: Vec<_> = self.peers().into_iter().map(|peer| (peer, None)).collect();
        if self.runtime.check_active().is_err() {
            return replies;
        }
        let (tx, rx) = mpsc::channel();
        let request = Arc::new(Request::Vote(request));
        for (index, (peer, _)) in replies.iter().enumerate() {
            let peer = peer.clone();
            let runtime = self.runtime.clone();
            let tx = tx.clone();
            let request = request.clone();
            let _ = thread::Builder::new().spawn(move || {
                let response = runtime.ask(&peer, &request, deadline);
                if let Ok(reply) = response {
                    let _ = tx.send((index, reply));
                }
            });
        }
        drop(tx);
        while let Ok((index, (peer, response))) =
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            replies[index] = (peer, Some(response));
        }
        replies
    }

    /// Stream to a temporary file. Never expose partial or unverified bytes.
    pub fn fetch(&self, hash: &str, size: u64) -> Result<()> {
        let path = self.runtime.object_path(hash, size)?;
        self.fetches
            .run(hash, size, || self.fetch_object(&path, hash, size))
    }

    fn fetch_object(&self, path: &Path, hash: &str, size: u64) -> Result<()> {
        if let Ok(metadata) = fs::symlink_metadata(path)
            && metadata.is_file()
            && metadata.len() == size
            && blake3::Hasher::new()
                .update_reader(File::open(path)?)?
                .finalize()
                .to_hex()
                .as_str()
                == hash
        {
            return Ok(());
        }
        self.runtime.check_active()?;
        for peer in self.peers().into_iter().filter(|p| p.online) {
            if let Ok((mut conn, _)) =
                self.runtime
                    .connect(endpoint(&peer.address)?, &peer.node_id, IO_TIMEOUT)
                && conn
                    .write_json(&Request::Fetch {
                        hash: hash.to_owned(),
                        size,
                    })
                    .is_ok()
                && conn.download(path, hash, size).is_ok()
            {
                return Ok(());
            }
        }
        bail!("no peer supplied a valid copy of attachment {hash}")
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Runtime {
    fn check_active(&self) -> Result<()> {
        ensure!(
            !self.stopped.load(Ordering::Acquire) && !self.paused.load(Ordering::Acquire),
            "network paused or stopped"
        );
        Ok(())
    }

    fn object_path(&self, hash: &str, size: u64) -> Result<PathBuf> {
        ensure!(size <= self.max_bytes, "attachment too large");
        ensure!(
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "invalid attachment hash"
        );
        Ok(self.objects.join(hash))
    }

    fn handshake(
        &self,
        stream: TcpStream,
        client: bool,
        timeout: Duration,
    ) -> Result<(Channel<'_>, Peer)> {
        let std::net::IpAddr::V4(ip) = stream.peer_addr()?.ip() else {
            bail!("IPv4 required")
        };
        ensure!(private(ip), "not a private address");
        let mut channel = Channel::open(stream, self, client, timeout)?;
        let mut hello = self.hello.clone();
        hello.timestamp = now();
        if client {
            channel.write_json(&hello)?;
        }
        let remote: Hello = channel.read_json()?;
        if !client {
            channel.write_json(&hello)?;
        }
        self.check_active()?;
        let peer = self.peers.lock().unwrap().register(self, remote, ip)?;
        Ok((channel, peer))
    }

    fn connect(
        &self,
        address: SocketAddrV4,
        expected_id: &str,
        timeout: Duration,
    ) -> Result<(Channel<'_>, Peer)> {
        self.check_active()?;
        ensure!(private(*address.ip()), "not a private address");
        let stream = TcpStream::connect_timeout(&address.into(), timeout.min(VOTE_TIMEOUT))?;
        let (conn, peer) = self.handshake(stream, true, timeout)?;
        ensure!(
            expected_id.is_empty() || expected_id == peer.node_id,
            "peer changed address"
        );
        Ok((conn, peer))
    }

    fn ask(&self, peer: &Peer, request: &Request, deadline: Instant) -> Result<(Peer, Value)> {
        let timeout = deadline
            .checked_duration_since(Instant::now())
            .context("vote expired")?;
        let (mut conn, remote) = self.connect(endpoint(&peer.address)?, &peer.node_id, timeout)?;
        ensure!(Instant::now() < deadline, "vote expired");
        conn.write_json(request)?;
        Ok((remote, conn.read_json()?))
    }

    fn apply_sync(
        &self,
        peer: &Peer,
        before: &Value,
        target: &Value,
        delta: Value,
    ) -> Result<bool> {
        self.check_active()?;
        self.handler.apply(&peer.node_id, delta)?;
        // An idle exchange must not take the daemon lock a second time.
        if before == target {
            return Ok(false);
        }
        Ok(progress_with_backlog(
            before,
            target,
            &self.handler.summary(),
        ))
    }

    fn sync(&self, address: SocketAddrV4) -> Result<bool> {
        let (mut conn, peer) = self.connect(address, "", IO_TIMEOUT)?;
        let local = self.handler.summary();
        conn.write_json(&Request::Sync(local.clone()))?;
        let summary: Value = conn.read_json()?;
        let delta = self.handler.delta(summary.clone())?;
        // Fixed direction avoids both ends blocking on large writes.
        let remote = conn.read_json()?;
        conn.write_json(&delta)?;
        self.apply_sync(&peer, &local, &summary, remote)
    }

    fn respond(&self, stream: TcpStream) -> Result<Option<SocketAddrV4>> {
        let (mut conn, peer) = self.handshake(stream, false, IO_TIMEOUT)?;
        match conn.read_json()? {
            Request::Sync(summary) => {
                let local = self.handler.summary();
                conn.write_json(&local)?;
                conn.write_json(&self.handler.delta(summary.clone())?)?;
                let remote = conn.read_json()?;
                if self.apply_sync(&peer, &local, &summary, remote)? {
                    return Ok(Some(endpoint(&peer.address)?));
                }
            }
            Request::Vote(request) => conn.write_json(&self.handler.vote(request)?)?,
            Request::Fetch { hash, size } => conn.upload(&hash, size)?,
        }
        Ok(None)
    }
}

// Summaries are the contiguous sequence numbers for every origin (including
// forwarded events). A batch may fill the last gap for one origin and leave
// only another origin outstanding, regardless of the batch's count or bytes.
fn progress_with_backlog(before: &Value, target: &Value, after: &Value) -> bool {
    let Some(cursors) = target.as_object() else {
        return false;
    };
    let mut advanced = false;
    let mut remaining = false;
    for (origin, end) in cursors {
        let Some(end) = end.as_u64() else {
            return false;
        };
        let start = before[origin].as_u64().unwrap_or_default();
        let current = after[origin].as_u64().unwrap_or_default();
        advanced |= start < end && start < current;
        remaining |= current < end;
    }
    advanced && remaining
}
