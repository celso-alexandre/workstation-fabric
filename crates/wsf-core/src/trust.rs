//! Trust store of paired peers, persisted as `peers.json`.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{DeviceId, Result, read_json, write_json};

/// Most recent successful addresses kept per peer.
const MAX_ADDRS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedPeer {
    pub id: DeviceId,
    pub name: String,
    /// Seconds since the Unix epoch.
    pub paired_at: u64,
    /// Most recent successful addresses, newest first.
    #[serde(default)]
    pub addrs: Vec<SocketAddr>,
    /// This peer may control this device's keyboard and mouse. Pairing does
    /// not grant it.
    #[serde(default)]
    pub allow_control: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    peers: Vec<PairedPeer>,
}

pub struct TrustStore {
    path: PathBuf,
    peers: Vec<PairedPeer>,
}

impl TrustStore {
    pub fn load(home: &Path) -> Result<TrustStore> {
        let path = home.join("peers.json");
        let file: File = read_json(&path)?.unwrap_or_default();
        Ok(TrustStore {
            path,
            peers: file.peers,
        })
    }

    fn save(&self) -> Result<()> {
        write_json(
            &self.path,
            &File {
                peers: self.peers.clone(),
            },
        )
    }

    pub fn peers(&self) -> &[PairedPeer] {
        &self.peers
    }

    pub fn get(&self, id: DeviceId) -> Option<&PairedPeer> {
        self.peers.iter().find(|p| p.id == id)
    }

    pub fn contains(&self, id: DeviceId) -> bool {
        self.get(id).is_some()
    }

    /// Adds or replaces a peer and saves.
    pub fn insert(&mut self, peer: PairedPeer) -> Result<()> {
        self.peers.retain(|p| p.id != peer.id);
        self.peers.push(peer);
        self.save()
    }

    /// Removes a peer and saves. Returns whether it was present.
    pub fn remove(&mut self, id: DeviceId) -> Result<bool> {
        let before = self.peers.len();
        self.peers.retain(|p| p.id != id);
        if self.peers.len() == before {
            return Ok(false);
        }
        self.save()?;
        Ok(true)
    }

    /// Records a successful session: newest address first, at most
    /// [`MAX_ADDRS`] unique addresses, and the name the peer announced.
    /// Saves only if something changed.
    pub fn record_session(&mut self, id: DeviceId, addr: SocketAddr, name: &str) -> Result<()> {
        let Some(peer) = self.peers.iter_mut().find(|p| p.id == id) else {
            return Ok(());
        };
        let addr = canonical(addr);
        if peer.addrs.first() == Some(&addr) && peer.name == name {
            return Ok(());
        }
        peer.addrs.retain(|a| *a != addr);
        peer.addrs.insert(0, addr);
        peer.addrs.truncate(MAX_ADDRS);
        peer.name = name.to_string();
        self.save()
    }

    /// Sets whether `id` may control this device and saves. Returns whether
    /// the peer is paired.
    pub fn set_allow_control(&mut self, id: DeviceId, allow: bool) -> Result<bool> {
        let Some(peer) = self.peers.iter_mut().find(|p| p.id == id) else {
            return Ok(false);
        };
        if peer.allow_control != allow {
            peer.allow_control = allow;
            self.save()?;
        }
        Ok(true)
    }

    pub fn resolve_prefix(&self, prefix: &str) -> Result<DeviceId> {
        DeviceId::resolve_prefix(prefix, self.peers.iter().map(|p| p.id))
    }
}

/// IPv4-mapped IPv6 addresses (seen on dual-stack sockets) become plain IPv4,
/// so they can be dialed from an IPv4-only socket too.
pub fn canonical(addr: SocketAddr) -> SocketAddr {
    SocketAddr::new(addr.ip().to_canonical(), addr.port())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(byte: u8) -> PairedPeer {
        PairedPeer {
            id: DeviceId([byte; 32]),
            name: format!("peer {byte}"),
            paired_at: 1,
            addrs: vec![],
            allow_control: false,
        }
    }

    #[test]
    fn roundtrip_and_replace() {
        let home = crate::temp_dir("trust");
        let mut store = TrustStore::load(&home).unwrap();
        assert!(store.peers().is_empty());
        store.insert(peer(1)).unwrap();
        store.insert(peer(2)).unwrap();
        let mut renamed = peer(1);
        renamed.name = "renamed".into();
        store.insert(renamed).unwrap();

        let reloaded = TrustStore::load(&home).unwrap();
        assert_eq!(reloaded.peers().len(), 2);
        assert_eq!(reloaded.get(DeviceId([1; 32])).unwrap().name, "renamed");
        assert!(!home.join(".peers.json.tmp").exists());

        let mut store = reloaded;
        assert!(store.remove(DeviceId([2; 32])).unwrap());
        assert!(!store.remove(DeviceId([2; 32])).unwrap());
        assert_eq!(TrustStore::load(&home).unwrap().peers().len(), 1);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn records_recent_addresses() {
        let home = crate::temp_dir("trust-addrs");
        let mut store = TrustStore::load(&home).unwrap();
        store.insert(peer(1)).unwrap();
        let id = DeviceId([1; 32]);
        for port in [1, 2, 3, 4, 5, 3] {
            let addr: SocketAddr = format!("10.0.0.1:{port}").parse().unwrap();
            store.record_session(id, addr, "n").unwrap();
        }
        let mapped: SocketAddr = "[::ffff:10.0.0.9]:7".parse().unwrap();
        store.record_session(id, mapped, "n").unwrap();
        let addrs: Vec<String> = TrustStore::load(&home)
            .unwrap()
            .get(id)
            .unwrap()
            .addrs
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            addrs,
            ["10.0.0.9:7", "10.0.0.1:3", "10.0.0.1:5", "10.0.0.1:4"]
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn control_permission_persists_and_defaults_off() {
        let home = crate::temp_dir("trust-allow");
        // A Phase 1 file without the field loads with control denied.
        std::fs::write(
            home.join("peers.json"),
            format!(
                r#"{{"peers":[{{"id":"{}","name":"old","paired_at":1}}]}}"#,
                DeviceId([1; 32])
            ),
        )
        .unwrap();
        let mut store = TrustStore::load(&home).unwrap();
        let id = DeviceId([1; 32]);
        assert!(!store.get(id).unwrap().allow_control);
        assert!(store.set_allow_control(id, true).unwrap());
        assert!(!store.set_allow_control(DeviceId([2; 32]), true).unwrap());
        assert!(
            TrustStore::load(&home)
                .unwrap()
                .get(id)
                .unwrap()
                .allow_control
        );
        // Unpair removes the permission with the peer.
        store.remove(id).unwrap();
        store.insert(peer(1)).unwrap();
        assert!(
            !TrustStore::load(&home)
                .unwrap()
                .get(id)
                .unwrap()
                .allow_control
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn rejects_corrupt_file() {
        let home = crate::temp_dir("trust-corrupt");
        std::fs::write(home.join("peers.json"), b"{not json").unwrap();
        assert!(matches!(
            TrustStore::load(&home),
            Err(crate::Error::InvalidFile { .. })
        ));
        std::fs::remove_dir_all(home).unwrap();
    }
}
