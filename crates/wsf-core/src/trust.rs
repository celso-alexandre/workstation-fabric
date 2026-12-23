//! Trust store of paired peers, persisted as `peers.json`.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{DeviceId, Error, Result, read_json, unix_now, write_json};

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
    /// This peer may watch the screens of this device.
    #[serde(default)]
    pub allow_view: bool,
    /// This peer may create virtual displays here and watch those.
    #[serde(default)]
    pub allow_extend: bool,
    /// Copies here go to this peer, and its copies may land here, while it
    /// allows this device too.
    #[serde(default)]
    pub allow_clipboard: bool,
    /// This peer may hear this device's system audio.
    #[serde(default)]
    pub allow_audio: bool,
    /// This peer may hear this device's microphone.
    #[serde(default)]
    pub allow_microphone: bool,
    /// This peer may save, switch, rename and delete this device's parts of
    /// workstation contexts that name it.
    #[serde(default)]
    pub allow_contexts: bool,
    /// This peer may send files, which are saved here without a question.
    #[serde(default)]
    pub allow_files: bool,
    /// Both stay awake while one is in use: this device hears when the peer
    /// is, and tells it when this one is, while it allows this device too.
    #[serde(default)]
    pub allow_awake: bool,
    /// The size in percent of the bar on a picture of this peer that covers a monitor; 0, as at
    /// first: none.
    #[serde(default)]
    pub bar_percent: u16,
    /// Its hardware address, for starting its computer.
    #[serde(default)]
    pub wol_mac: Option<[u8; 6]>,
    /// Its computer is started without a question when something of it is asked for.
    #[serde(default)]
    pub wol_auto: bool,
    /// This peer may turn this device's camera on and see it.
    #[serde(default)]
    pub allow_camera: bool,
}

/// The size of the bar on a picture once it is on, unless the user chose another.
pub const USUAL_BAR: u16 = 100;
/// The sizes that can be chosen, beside 0 for none.
pub const BAR_SIZES: std::ops::RangeInclusive<u16> = 50..=400;

impl PairedPeer {
    /// A peer paired now, without any permission.
    pub fn new(id: DeviceId, name: &str, addrs: Vec<SocketAddr>) -> PairedPeer {
        PairedPeer {
            id,
            name: name.to_string(),
            paired_at: unix_now(),
            addrs,
            allow_control: false,
            allow_view: false,
            allow_extend: false,
            allow_clipboard: false,
            allow_audio: false,
            allow_microphone: false,
            allow_contexts: false,
            allow_files: false,
            allow_awake: false,
            bar_percent: 0,
            wol_mac: None,
            wol_auto: false,
            allow_camera: false,
        }
    }

    pub fn allows(&self, what: Capability) -> bool {
        match what {
            Capability::Control => self.allow_control,
            Capability::View => self.allow_view,
            Capability::Extend => self.allow_extend,
            Capability::Clipboard => self.allow_clipboard,
            Capability::Audio => self.allow_audio,
            Capability::Microphone => self.allow_microphone,
            Capability::Contexts => self.allow_contexts,
            Capability::Files => self.allow_files,
            Capability::Awake => self.allow_awake,
            Capability::Camera => self.allow_camera,
        }
    }
}

/// What a peer may do with this device. Each is granted on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    Control,
    View,
    Extend,
    Clipboard,
    /// Hear this device's system audio.
    Audio,
    /// Hear this device's microphone.
    Microphone,
    /// Save, switch, rename and delete this device's parts of workstation
    /// contexts that name the peer.
    Contexts,
    /// Send files, saved in the receiving folder.
    Files,
    /// Keep this device from locking and blanking while the peer is in use,
    /// and hear when this device is.
    Awake,
    /// Turn this device's camera on and see it.
    Camera,
}

impl std::str::FromStr for Capability {
    type Err = Error;

    fn from_str(s: &str) -> Result<Capability> {
        match s {
            "control" => Ok(Capability::Control),
            "view" => Ok(Capability::View),
            "extend" => Ok(Capability::Extend),
            "clipboard" => Ok(Capability::Clipboard),
            "audio" => Ok(Capability::Audio),
            "microphone" => Ok(Capability::Microphone),
            "contexts" => Ok(Capability::Contexts),
            "files" => Ok(Capability::Files),
            "awake" => Ok(Capability::Awake),
            "camera" => Ok(Capability::Camera),
            _ => Err(Error::Config(format!(
                "unknown permission {s:?}; use control, view, extend, clipboard, audio, microphone, contexts, files, awake or camera"
            ))),
        }
    }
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

    /// Grants or withdraws a permission of `id` and saves. Returns whether
    /// the peer is paired.
    pub fn set_allow(&mut self, id: DeviceId, what: Capability, allow: bool) -> Result<bool> {
        let Some(peer) = self.peers.iter_mut().find(|p| p.id == id) else {
            return Ok(false);
        };
        let flag = match what {
            Capability::Control => &mut peer.allow_control,
            Capability::View => &mut peer.allow_view,
            Capability::Extend => &mut peer.allow_extend,
            Capability::Clipboard => &mut peer.allow_clipboard,
            Capability::Audio => &mut peer.allow_audio,
            Capability::Microphone => &mut peer.allow_microphone,
            Capability::Contexts => &mut peer.allow_contexts,
            Capability::Files => &mut peer.allow_files,
            Capability::Awake => &mut peer.allow_awake,
            Capability::Camera => &mut peer.allow_camera,
        };
        if *flag != allow {
            *flag = allow;
            self.save()?;
        }
        Ok(true)
    }

    /// Sets the size of the bar on pictures of `id`, 0 for none, and saves.
    pub fn set_bar(&mut self, id: DeviceId, percent: u16) -> Result<()> {
        if percent != 0 && !BAR_SIZES.contains(&percent) {
            return Err(Error::Config(format!(
                "the size of the bar is {} to {} percent",
                BAR_SIZES.start(),
                BAR_SIZES.end()
            )));
        }
        let peer = self.peers.iter_mut().find(|p| p.id == id);
        let peer = peer.ok_or_else(|| Error::UnknownDevice(id.to_string()))?;
        if peer.bar_percent != percent {
            peer.bar_percent = percent;
            self.save()?;
        }
        Ok(())
    }

    /// Changes what is given and saves if that is new. Returns whether the peer is paired.
    pub fn set_wol(
        &mut self,
        id: DeviceId,
        mac: Option<[u8; 6]>,
        auto: Option<bool>,
    ) -> Result<bool> {
        let Some(peer) = self.peers.iter_mut().find(|p| p.id == id) else {
            return Ok(false);
        };
        let now = (mac.or(peer.wol_mac), auto.unwrap_or(peer.wol_auto));
        if now != (peer.wol_mac, peer.wol_auto) {
            (peer.wol_mac, peer.wol_auto) = now;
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

    #[test]
    fn a_peer_of_an_older_file_has_no_bar() {
        let mut old = serde_json::to_value(peer(1)).unwrap();
        old.as_object_mut().unwrap().remove("bar_percent");
        let read: PairedPeer = serde_json::from_value(old).unwrap();
        assert_eq!(read, peer(1));
    }

    fn peer(byte: u8) -> PairedPeer {
        PairedPeer::new(DeviceId([byte; 32]), &format!("peer {byte}"), vec![])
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
    fn permissions_persist_and_default_off() {
        use Capability::{Audio, Clipboard, Control, Extend, Microphone, View};
        let allowed = |home: &Path| {
            let store = TrustStore::load(home).unwrap();
            let peer = store.get(DeviceId([1; 32])).unwrap();
            [Control, View, Extend, Clipboard, Audio, Microphone].map(|what| peer.allows(what))
        };
        let home = crate::temp_dir("trust-allow");
        // A Phase 1 file without the fields loads with everything denied, and
        // a file of 0.1.1 (before audio) with both audio permissions off.
        std::fs::write(
            home.join("peers.json"),
            format!(
                r#"{{"peers":[{{"id":"{}","name":"old","paired_at":1}}]}}"#,
                DeviceId([1; 32])
            ),
        )
        .unwrap();
        assert_eq!(allowed(&home), [false; 6]);
        std::fs::write(
            home.join("peers.json"),
            format!(
                r#"{{"peers":[{{"id":"{}","name":"old","paired_at":1,"allow_control":true,
                "allow_view":true,"allow_extend":true,"allow_clipboard":true}}]}}"#,
                DeviceId([1; 32])
            ),
        )
        .unwrap();
        assert_eq!(allowed(&home), [true, true, true, true, false, false]);
        let mut store = TrustStore::load(&home).unwrap();
        let id = DeviceId([1; 32]);
        for what in [Control, View, Extend, Clipboard] {
            store.set_allow(id, what, false).unwrap();
        }
        assert!(!store.set_allow(DeviceId([2; 32]), Control, true).unwrap());
        // Each is granted and withdrawn on its own.
        assert!(store.set_allow(id, Control, true).unwrap());
        assert_eq!(allowed(&home), [true, false, false, false, false, false]);
        assert!(store.set_allow(id, View, true).unwrap());
        assert_eq!(allowed(&home), [true, true, false, false, false, false]);
        assert!(store.set_allow(id, Extend, true).unwrap());
        assert!(store.set_allow(id, View, false).unwrap());
        assert_eq!(allowed(&home), [true, false, true, false, false, false]);
        assert!(store.set_allow(id, Clipboard, true).unwrap());
        assert!(store.set_allow(id, Control, false).unwrap());
        assert_eq!(allowed(&home), [false, false, true, true, false, false]);
        assert!(store.set_allow(id, Microphone, true).unwrap());
        assert_eq!(allowed(&home), [false, false, true, true, false, true]);
        assert!(store.set_allow(id, Audio, true).unwrap());
        assert!(store.set_allow(id, Microphone, false).unwrap());
        assert_eq!(allowed(&home), [false, false, true, true, true, false]);
        assert_eq!("clipboard".parse::<Capability>().unwrap(), Clipboard);
        assert_eq!("audio".parse::<Capability>().unwrap(), Audio);
        assert_eq!("microphone".parse::<Capability>().unwrap(), Microphone);
        assert_eq!(
            "contexts".parse::<Capability>().unwrap(),
            Capability::Contexts
        );
        assert_eq!("files".parse::<Capability>().unwrap(), Capability::Files);
        assert_eq!("awake".parse::<Capability>().unwrap(), Capability::Awake);
        assert_eq!("camera".parse::<Capability>().unwrap(), Capability::Camera);
        let stored = TrustStore::load(&home).unwrap().get(id).cloned().unwrap();
        assert!(!stored.allows(Capability::Contexts), "a file of 0.1.1");
        assert!(!stored.allows(Capability::Files), "a file of 0.1.1");
        assert!(!stored.allows(Capability::Awake), "a file of 0.1.1");
        assert!(!stored.allows(Capability::Camera), "a file of 0.1.1");
        assert!(store.set_allow(id, Capability::Awake, true).unwrap());
        assert!(store.set_allow(id, Capability::Camera, true).unwrap());
        let stored = TrustStore::load(&home).unwrap().get(id).cloned().unwrap();
        assert!(stored.allows(Capability::Awake));
        assert!(stored.allows(Capability::Camera));
        assert_eq!(allowed(&home), [false, false, true, true, true, false]);
        // Unpair removes the permissions with the peer.
        store.remove(id).unwrap();
        store.insert(peer(1)).unwrap();
        assert_eq!(allowed(&home), [false; 6]);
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
