use super::{INTERVAL, PORT, Runtime, endpoint, private};
use std::{
    collections::BTreeSet,
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, UdpSocket},
    sync::{Arc, atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

const WORKERS: usize = 16;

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

fn discover(
    socket: &UdpSocket,
    local: &[u8; 66],
    runtime: &Runtime,
    pending: &mut BTreeSet<SocketAddrV4>,
) {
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
            if port > 0 && pending.len() < super::MAX_PEERS * 2 {
                pending.insert(SocketAddrV4::new(*sender.ip(), port));
            }
        }
    }
}

pub(super) fn listen(runtime: Arc<Runtime>, tcp: TcpListener, udp: Option<UdpSocket>) {
    let local = beacon(&runtime.key, &runtime.hello.instance, runtime.hello.port);
    let mut next = Instant::now();
    let mut pending = BTreeSet::new();
    let mut dialing = BTreeSet::new();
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
            let periodic = Instant::now() >= next;
            if let Some(socket) = &udp {
                if periodic {
                    broadcast(socket, &local);
                }
                discover(socket, &local, &runtime, &mut pending);
            }
            if runtime.dirty.swap(false, Ordering::AcqRel) || periodic {
                if periodic {
                    next = Instant::now() + INTERVAL;
                }
                let peers = runtime.peers.lock().unwrap().list(&runtime);
                pending.extend(peers.iter().filter_map(|p| endpoint(&p.address).ok()));
            }
            for addr in done.try_iter() {
                dialing.remove(&addr);
            }
            // A notification received during a download queues another round.
            pending.retain(|addr| {
                if dialing.len() >= WORKERS || dialing.contains(addr) {
                    return true;
                }
                let tx = completed.clone();
                let shared = runtime.clone();
                let address = *addr;
                if thread::Builder::new()
                    .spawn(move || {
                        let _ = shared.sync(address);
                        let _ = tx.send(address);
                    })
                    .is_ok()
                {
                    dialing.insert(address);
                }
                false
            });
        }
        thread::park_timeout(Duration::from_millis(30));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
