use super::{INTERVAL, PORT, Runtime, endpoint, private};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, UdpSocket},
    sync::{Arc, atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

const WORKERS: usize = 16;
const MAX_RETRY: Duration = Duration::from_secs(64);

// Only the listener schedules regular syncs. Votes still contact every peer
// under their own deadline, independent of these workers and retry timers.
#[derive(Default)]
struct SyncQueue {
    pending: VecDeque<SocketAddrV4>,
    online: BTreeSet<SocketAddrV4>,
    // A beacon received during an attempt overrides its eventual failure.
    dialing: BTreeMap<SocketAddrV4, bool>,
    retries: BTreeMap<SocketAddrV4, (Instant, Duration)>,
}

impl SyncQueue {
    fn enqueue(&mut self, address: SocketAddrV4) {
        if !self.pending.contains(&address) {
            self.pending.push_back(address);
        }
    }

    fn discovered(&mut self, address: SocketAddrV4) {
        self.retries.remove(&address);
        if let Some(rediscovered) = self.dialing.get_mut(&address) {
            *rediscovered = true;
        }
        self.enqueue(address);
    }

    fn refresh(&mut self, peers: impl IntoIterator<Item = (SocketAddrV4, bool)>, now: Instant) {
        let mut known = BTreeSet::new();
        self.online.clear();
        for (address, online) in peers {
            known.insert(address);
            if online {
                // Includes peers that reconnected via an incoming handshake.
                self.online.insert(address);
                self.retries.remove(&address);
            }
            if self
                .retries
                .get(&address)
                .is_none_or(|(until, _)| now >= *until)
            {
                self.enqueue(address);
            }
        }
        self.retries.retain(|addr, _| known.contains(addr));
    }

    fn next(&mut self) -> Option<SocketAddrV4> {
        if self.dialing.len() >= WORKERS {
            return None;
        }
        // Keep one slot for heartbeats even when all manual probes stall.
        // Preserve FIFO order within each class across repeated notifications.
        let available = |addr: &SocketAddrV4| !self.dialing.contains_key(addr);
        let index = self
            .pending
            .iter()
            .position(|addr| available(addr) && self.online.contains(addr))
            .or_else(|| {
                if self.dialing.len() < WORKERS - 1 {
                    self.pending.iter().position(available)
                } else {
                    None
                }
            })?;
        let address = self.pending.remove(index)?;
        self.dialing.insert(address, false);
        Some(address)
    }

    fn finish(&mut self, address: SocketAddrV4, success: bool, now: Instant) {
        let rediscovered = self.dialing.remove(&address);
        if success || rediscovered == Some(true) || self.online.contains(&address) {
            self.retries.remove(&address);
        } else {
            self.pending.retain(|addr| *addr != address);
            let delay = self
                .retries
                .get(&address)
                .map_or(INTERVAL * 2, |(_, delay)| (*delay * 2).min(MAX_RETRY));
            self.retries.insert(address, (now + delay, delay));
        }
    }
}

pub(super) fn bind() -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT))?;
    socket.set_nonblocking(true)?;
    socket.set_broadcast(true)?;
    Ok(socket)
}

// The random per-process token also lets us discover a PC that has cloned
// our node_id. Device names and stable IDs only travel inside Noise.
fn beacon(key: &[u8; 32], instance: &str, port: u16) -> [u8; 66] {
    let mut packet = [0; 66];
    packet[..32].copy_from_slice(blake3::keyed_hash(key, instance.as_bytes()).as_bytes());
    packet[32..34].copy_from_slice(&port.to_be_bytes());
    let mac = blake3::keyed_hash(key, &packet[..34]);
    packet[34..].copy_from_slice(mac.as_bytes());
    packet
}

fn recognized(key: &[u8; 32], packet: &[u8]) -> bool {
    packet.len() == 66 && blake3::keyed_hash(key, &packet[..34]).as_bytes() == &packet[34..]
}

fn broadcast(socket: &UdpSocket, packet: &[u8]) {
    let mut addresses = BTreeSet::new();
    for interface in if_addrs::get_if_addrs().unwrap_or_default() {
        if let if_addrs::IfAddr::V4(v4) = interface.addr
            && !v4.ip.is_loopback()
            && private(v4.ip)
            && v4.prefixlen < 31
            && let Some(ip) = v4.broadcast
            && private(ip)
        {
            addresses.insert(ip);
        }
    }
    for ip in addresses {
        let _ = socket.send_to(packet, (ip, PORT));
    }
}

fn discover(socket: &UdpSocket, local: &[u8; 66], runtime: &Runtime, queue: &mut SyncQueue) {
    let mut bytes = [0; 67];
    for _ in 0..32 {
        let Ok((size, SocketAddr::V4(sender))) = socket.recv_from(&mut bytes) else {
            break;
        };
        if private(*sender.ip())
            && sender.port() == PORT
            && recognized(&runtime.key, &bytes[..size])
            && bytes[..32] < local[..32]
        {
            let port = u16::from_be_bytes([bytes[32], bytes[33]]);
            if port > 0 && queue.pending.len() < super::MAX_PEERS * 2 {
                queue.discovered(SocketAddrV4::new(*sender.ip(), port));
            }
        }
    }
}

pub(super) fn listen(runtime: Arc<Runtime>, tcp: TcpListener, udp: Option<UdpSocket>) {
    let local = beacon(&runtime.key, &runtime.hello.instance, runtime.hello.port);
    let mut next = Instant::now();
    let mut queue = SyncQueue::default();
    let (completed, done) = mpsc::channel();
    let mut serving = Vec::<thread::JoinHandle<()>>::new();
    while !runtime.stopped.load(Ordering::Acquire) {
        let active = runtime.check_active().is_ok();
        serving.retain(|job| !job.is_finished());
        for _ in 0..WORKERS {
            let Ok((socket, SocketAddr::V4(sender))) = tcp.accept() else {
                break;
            };
            if active && private(*sender.ip()) && serving.len() < WORKERS {
                let shared = runtime.clone();
                if let Ok(job) = thread::Builder::new().spawn(move || {
                    // Ignore unauthenticated traffic and interrupted requests.
                    let _ = shared.respond(socket);
                }) {
                    serving.push(job);
                }
            }
        }
        if active {
            let now = Instant::now();
            for (addr, success) in done.try_iter() {
                queue.finish(addr, success, now);
            }
            let periodic = now >= next;
            if let Some(socket) = &udp {
                if periodic {
                    broadcast(socket, &local);
                }
                discover(socket, &local, &runtime, &mut queue);
            }
            if runtime.dirty.swap(false, Ordering::AcqRel) || periodic {
                if periodic {
                    next = Instant::now() + INTERVAL;
                }
                let peers = runtime.peers.lock().unwrap().list(&runtime);
                queue.refresh(
                    peers
                        .iter()
                        .filter_map(|p| Some((endpoint(&p.address).ok()?, p.online))),
                    now,
                );
            }
            // A notification received during a download queues another round.
            while let Some(address) = queue.next() {
                let tx = completed.clone();
                let shared = runtime.clone();
                if thread::Builder::new()
                    .spawn(move || {
                        let success = shared.sync(address).is_ok();
                        let _ = tx.send((address, success));
                    })
                    .is_err()
                {
                    queue.finish(address, false, now);
                }
            }
        }
        thread::park_timeout(Duration::from_millis(30));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(port: u16) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)
    }

    #[test]
    fn retry_is_per_endpoint_bounded_and_reset_by_recovery() {
        let mut queue = SyncQueue::default();
        let peer = address(1);
        let mut now = Instant::now();
        for delay in [8, 16, 32, 64, 64] {
            queue.refresh([(peer, false)], now);
            assert_eq!(queue.next(), Some(peer));
            // Even a change queued during the failed attempt must wait.
            queue.refresh([(peer, false)], now);
            queue.finish(peer, false, now);
            now += Duration::from_secs(delay);
            queue.refresh([(peer, false)], now - Duration::from_millis(1));
            assert_eq!(queue.next(), None);
        }
        queue.refresh([(peer, false)], now);
        assert_eq!(queue.next(), Some(peer));
        queue.finish(peer, true, now);
        queue.refresh([(peer, false)], now);
        assert_eq!(queue.next(), Some(peer));
        queue.finish(peer, false, now);
        queue.discovered(peer);
        assert_eq!(queue.next(), Some(peer));
        queue.discovered(peer);
        queue.finish(peer, false, now);
        assert_eq!(queue.next(), Some(peer));
        queue.finish(peer, false, now);
        // Incoming authenticated activity makes the peer online.
        queue.refresh([(peer, true)], now);
        assert_eq!(queue.next(), Some(peer));
        queue.refresh([(peer, true)], now);
        queue.refresh([(peer, true)], now);
        assert_eq!(queue.next(), None);
        queue.finish(peer, true, now);
        assert_eq!(queue.next(), Some(peer));
        queue.finish(peer, true, now);
        assert_eq!(queue.next(), None);
    }

    #[test]
    fn sleeping_peers_leave_capacity_for_live_updates_and_retry_fairly() {
        let live = address(100);
        for count in [1, 16, 32] {
            let mut queue = SyncQueue::default();
            let start = Instant::now();
            let mut attempts = vec![0; count];
            for tick in 0..900 {
                let now = start + INTERVAL * tick;
                let offline = (1..=count).map(|n| (address(n as u16), false));
                queue.refresh(offline.clone(), now);
                let mut held = vec![];
                while let Some(addr) = queue.next() {
                    held.push(addr);
                    attempts[addr.port() as usize - 1] += 1;
                }
                assert!(held.len() < WORKERS);
                queue.refresh(offline.chain([(live, true)]), now);
                assert_eq!(queue.next(), Some(live));
                queue.finish(live, true, now);
                for addr in held {
                    queue.finish(addr, false, now);
                }
            }
            // Immediate failures at 0, 8, 24, 56 seconds, then every 64 s.
            assert_eq!(attempts, vec![59; count]);
        }
    }

    #[test]
    fn group_and_port_authenticated() {
        let mut data = beacon(&[1; 32], "win", PORT);
        assert!(recognized(&[1; 32], &data));
        assert!(!recognized(&[2; 32], &data));
        assert!(!recognized(&[1; 32], &data[..65]));
        data[32] ^= 1;
        assert!(!recognized(&[1; 32], &data));
    }
}
