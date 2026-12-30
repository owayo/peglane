use super::{
    Hello, INTERVAL, MAX_PEERS, Peer, Runtime, VERSION, endpoint, now, valid_emoji, valid_name,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    net::{Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::Instant,
};
use tempfile::NamedTempFile;

struct Known {
    peer: Peer,
    instance: String,
    seen: Option<Instant>,
}

impl Known {
    fn online(&self) -> bool {
        self.seen.is_some_and(|seen| seen.elapsed() < INTERVAL * 3)
    }
}

pub(super) struct Peers {
    known: BTreeMap<String, Known>,
    warnings: BTreeSet<String>,
    cache: PathBuf,
    scope: String,
}

impl Peers {
    /// Remember offline names across daemon restarts. Never send to addresses
    /// from a different group, even if settings were replaced by hand.
    pub fn load(objects: &Path, local_id: &str, key: &[u8; 32]) -> Self {
        let cache = objects.join(".peers.json");
        let scope = blake3::keyed_hash(key, local_id.as_bytes())
            .to_hex()
            .to_string();
        let mut known = BTreeMap::new();
        if let Ok(bytes) = fs::read(&cache)
            && let Ok((group, peers)) = serde_json::from_slice::<(String, Vec<Peer>)>(&bytes)
            && group == scope
        {
            for mut peer in peers.into_iter().take(MAX_PEERS) {
                if !valid_emoji(&peer.emoji) {
                    peer.emoji.clear();
                }
                if peer.node_id != local_id
                    && valid_name(&peer.node_id)
                    && valid_name(&peer.name)
                    && endpoint(&peer.address).is_ok()
                {
                    known.insert(
                        peer.node_id.clone(),
                        Known {
                            peer,
                            instance: String::new(),
                            seen: None,
                        },
                    );
                }
            }
        }
        Self {
            known,
            warnings: BTreeSet::new(),
            cache,
            scope,
        }
    }

    fn save(&self) -> Result<()> {
        let peers: Vec<_> = self.known.values().map(|k| &k.peer).collect();
        let mut temp = NamedTempFile::new_in(self.cache.parent().unwrap())?;
        serde_json::to_writer(&mut temp, &(&self.scope, peers))?;
        temp.persist(&self.cache)?;
        Ok(())
    }

    pub fn warnings(&self) -> Vec<String> {
        self.warnings.iter().cloned().collect()
    }

    pub fn warn(&mut self, message: String) {
        if self.warnings.len() < MAX_PEERS {
            self.warnings.insert(message);
        }
    }

    pub fn list(&self, runtime: &Runtime) -> Vec<Peer> {
        let active = runtime.check_active().is_ok();
        let mut peers: Vec<Peer> = self
            .known
            .values()
            .map(|known| Peer {
                online: active && known.online(),
                ..known.peer.clone()
            })
            .collect();
        // A configured address participates in votes even before the first
        // heartbeat. Failed connections are reported as unconfirmed addresses.
        for address in &runtime.manual {
            let address = address.to_string();
            if !peers.iter().any(|p| p.address == address) {
                peers.push(Peer {
                    node_id: String::new(),
                    name: address.clone(),
                    emoji: String::new(),
                    address,
                    online: false,
                });
            }
        }
        peers
    }

    pub fn forget(&mut self, runtime: &Runtime, id: &str) -> Result<()> {
        let known = self.known.get(id).context("Unknown peer ID")?;
        // The list presents every peer as offline while paused. Check the
        // actual heartbeat here, under the same lock as registration.
        ensure!(!known.online(), "Cannot remove an online peer");
        ensure!(
            !runtime.manual.contains(&endpoint(&known.peer.address)?),
            "Remove {} from Manual peers and save settings first",
            known.peer.address
        );
        let removed = self.known.remove(id).unwrap();
        if let Err(error) = self.save() {
            self.known.insert(id.to_owned(), removed);
            return Err(error.context("Unable to save peers"));
        }
        Ok(())
    }

    pub fn register(&mut self, runtime: &Runtime, remote: Hello, ip: Ipv4Addr) -> Result<Peer> {
        let local = &runtime.hello;
        ensure!(
            remote.port != 0
                && valid_name(&remote.node_id)
                && valid_name(&remote.name)
                && valid_name(&remote.instance),
            "invalid peer metadata"
        );
        ensure!(remote.instance != local.instance, "self connection");
        let address = SocketAddrV4::new(ip, remote.port).to_string();
        let previous = self.known.get(&remote.node_id);
        if remote.node_id == local.node_id
            || previous.is_some_and(|p| {
                p.online() && p.instance != remote.instance && p.peer.address != address
            })
        {
            // Two machines issuing events under our own node_id would corrupt
            // sequence numbers on every other peer. Suspend the entire group
            // connection until the local identity is repaired and restarted.
            if remote.node_id == local.node_id {
                runtime.stopped.store(true, Ordering::Release);
            }
            self.warn(format!(
                "Duplicate node_id on {} at {address}. Synchronization stopped.",
                remote.name
            ));
            bail!("duplicate node ID");
        }
        let version_warning = format!(
            "Protocol mismatch with {}. Update Peglane on both devices.",
            remote.name
        );
        if remote.version != VERSION {
            self.warn(version_warning);
            bail!("incompatible peer");
        }
        self.warnings.remove(&version_warning);
        let peer = Peer {
            node_id: remote.node_id,
            name: remote.name,
            // A newer client may know an emoji this version doesn't recognize.
            emoji: if valid_emoji(&remote.emoji) {
                remote.emoji
            } else {
                String::new()
            },
            address,
            online: true,
        };
        ensure!(
            previous.is_some() || self.known.len() < MAX_PEERS,
            "peer limit reached"
        );
        let changed = previous.is_none_or(|p| p.peer != peer);
        self.known.insert(
            peer.node_id.clone(),
            Known {
                peer: peer.clone(),
                instance: remote.instance,
                seen: Some(Instant::now()),
            },
        );
        let clock_warning = format!("Clock skew exceeds 5 minutes on {}.", peer.name);
        if now().abs_diff(remote.timestamp) > 300 {
            self.warn(clock_warning);
        } else {
            self.warnings.remove(&clock_warning);
        }
        if changed && let Err(error) = self.save() {
            self.warn(format!("Unable to save peers: {error}"));
        }
        Ok(peer)
    }
}
