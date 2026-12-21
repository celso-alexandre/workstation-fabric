//! Device identity: Ed25519 key, self-signed certificate and `DeviceId`, and
//! the move of the key into an OS credential store (D64).

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::str::FromStr;

use ring::digest::{SHA256, digest};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tracing::{debug, warn};

use crate::{Error, Result, write_atomic};

/// Shortest accepted device ID prefix in commands.
pub const MIN_PREFIX: usize = 6;
/// Length of the text form of a `DeviceId`.
pub const ID_TEXT_LEN: usize = 52;

const KEY_FILE: &str = "identity.key";
const CERT_FILE: &str = "identity.crt";
/// Where the key is when an OS store holds it: one line, `<store>` or
/// `<store> pending`. Exists only for keys that went to a store.
pub const MARKER_FILE: &str = "identity.key.where";
/// The blob of the Windows data protection store.
pub const DPAPI_FILE: &str = "identity.key.dpapi";
/// What the snapshot says of a key in `identity.key`.
const IN_FILE: &str = "a file in the home";

const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// `SHA-256(certificate DER)`. Text form: lowercase base32 without padding.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(pub [u8; 32]);

impl DeviceId {
    pub fn from_cert(cert_der: &[u8]) -> DeviceId {
        let mut id = [0; 32];
        id.copy_from_slice(digest(&SHA256, cert_der).as_ref());
        DeviceId(id)
    }

    /// First 16 characters of the text form, used as mDNS instance name and
    /// in console output.
    pub fn short(&self) -> String {
        self.to_string()[..16].to_string()
    }

    /// Resolves a text prefix (at least [`MIN_PREFIX`] characters) against a
    /// set of known IDs.
    pub fn resolve_prefix(
        prefix: &str,
        known: impl IntoIterator<Item = DeviceId>,
    ) -> Result<DeviceId> {
        let prefix = prefix.trim().to_ascii_lowercase();
        if prefix.len() < MIN_PREFIX {
            return Err(Error::PrefixTooShort);
        }
        let mut found = None;
        for id in known {
            if id.to_string().starts_with(&prefix) && found != Some(id) {
                if found.is_some() {
                    return Err(Error::AmbiguousPrefix(prefix));
                }
                found = Some(id);
            }
        }
        found.ok_or(Error::UnknownDevice(prefix))
    }
}

pub fn base32_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(5) * 8);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for &byte in data {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(BASE32[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// Decodes unpadded lowercase base32. Rejects non-zero trailing bits so each
/// value has exactly one text form.
pub fn base32_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 5 / 8);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for c in text.bytes() {
        let value = BASE32.iter().position(|&b| b == c)? as u32;
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    (bits < 5 && buffer & ((1 << bits) - 1) == 0).then_some(out)
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&base32_encode(&self.0))
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceId({})", self.short())
    }
}

impl FromStr for DeviceId {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        let invalid = || Error::Protocol(format!("invalid device ID {s:?}"));
        if s.len() != ID_TEXT_LEN {
            return Err(invalid());
        }
        let bytes = base32_decode(s).ok_or_else(invalid)?;
        Ok(DeviceId(bytes.try_into().map_err(|_| invalid())?))
    }
}

impl serde::Serialize for DeviceId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for DeviceId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// Key bytes, wiped from memory when dropped.
pub type KeyBytes = zeroize::Zeroizing<Vec<u8>>;

/// An OS credential store that holds the identity key in place of
/// `identity.key` (D64). Items are keyed by the device ID.
pub trait KeyStore: Send + Sync {
    fn kind(&self) -> StoreKind;
    /// `Err` with the reason when it cannot be used now.
    fn available(&self) -> Result<(), String>;
    /// Adds the key, replacing an item of the same device.
    fn put(&self, device: DeviceId, key: &[u8]) -> Result<(), String>;
    /// `None`: there is no item for the device.
    fn get(&self, device: DeviceId) -> Result<Option<KeyBytes>, String>;
    /// Removes the item; no item is no error.
    fn delete(&self, device: DeviceId) -> Result<(), String>;
    /// What changes when the store's provider has certainly restarted (the
    /// Linux boot ID), one word. A move pending since the same epoch stays
    /// pending: reading the key back from a provider that never restarted
    /// does not show that it keeps the key on disk. `None`: no such wait, or
    /// it cannot be read now.
    fn epoch(&self) -> Option<String> {
        None
    }
    /// The store confirms a move only by its epoch: without one now, no move
    /// starts or completes, and the key stays in its file.
    fn needs_epoch(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    /// Windows data protection, a blob in the home.
    Dpapi,
    /// The macOS login keychain.
    Keychain,
    /// The Secret Service of a Linux desktop.
    SecretService,
}

impl StoreKind {
    const ALL: [StoreKind; 3] = [
        StoreKind::Dpapi,
        StoreKind::Keychain,
        StoreKind::SecretService,
    ];

    /// Its word in [`MARKER_FILE`].
    pub fn word(self) -> &'static str {
        match self {
            StoreKind::Dpapi => "dpapi",
            StoreKind::Keychain => "keychain",
            StoreKind::SecretService => "secret-service",
        }
    }

    /// For people.
    pub fn name(self) -> &'static str {
        match self {
            StoreKind::Dpapi => "Windows data protection (DPAPI)",
            StoreKind::Keychain => "macOS keychain",
            StoreKind::SecretService => "Secret Service",
        }
    }
}

/// This device's key pair and certificate.
pub struct Identity {
    id: DeviceId,
    cert: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
}

impl Identity {
    pub fn generate() -> Result<Identity> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519)
            .map_err(|e| Error::Identity(e.to_string()))?;
        let cert = rcgen::CertificateParams::new(vec!["wsf".to_string()])
            .and_then(|params| params.self_signed(&key))
            .map_err(|e| Error::Identity(e.to_string()))?;
        Ok(Identity::from_parts(
            cert.der().to_vec(),
            key.serialize_der(),
        ))
    }

    fn from_parts(cert: Vec<u8>, key: Vec<u8>) -> Identity {
        Identity {
            id: DeviceId::from_cert(&cert),
            cert: CertificateDer::from(cert),
            key: PrivatePkcs8KeyDer::from(key),
        }
    }

    /// Loads `identity.key` and `identity.crt` from `home`, creating them on
    /// first start, without an OS store.
    pub fn load_or_create(home: &Path) -> Result<Identity> {
        Identity::load(home, None, false).map(|(identity, _)| identity)
    }

    /// Loads the identity of `home`, creating it as files on first start, and
    /// says where its key is, for people. An identity is never regenerated:
    /// a certificate without its key fails instead, and so does a key that
    /// [`MARKER_FILE`] places in a store that lost it or cannot be read.
    ///
    /// With `migrate` (the node, which holds the home lock) the key moves
    /// from `identity.key` into `store` over two starts: the first puts it
    /// and marks the move pending; the next reads it back and, if the store
    /// kept it, marks it done and deletes the file. Without `migrate` nothing
    /// is written to the store or deleted (`wsf id`).
    pub fn load(
        home: &Path,
        store: Option<&dyn KeyStore>,
        migrate: bool,
    ) -> Result<(Identity, String)> {
        let key_path = home.join(KEY_FILE);
        let cert_path = home.join(CERT_FILE);
        let marker = read_marker(home)?;
        let mut file_key = read_opt(&key_path)?.map(KeyBytes::new);
        let cert = match read_opt(&cert_path)? {
            Some(cert) => cert,
            None if file_key.is_none() && marker.is_none() => {
                fs::create_dir_all(home)?;
                let identity = Identity::generate()?;
                write_atomic(&key_path, identity.key.secret_pkcs8_der(), true)?;
                write_atomic(&cert_path, &identity.cert, false)?;
                file_key = Some(KeyBytes::new(identity.key.secret_pkcs8_der().to_vec()));
                identity.cert.to_vec()
            }
            None => {
                return Err(Error::Identity(format!(
                    "{} has an identity key but no identity.crt; refusing to create a new identity",
                    home.display()
                )));
            }
        };
        let id = DeviceId::from_cert(&cert);
        let mut leftover = false;
        let file = match file_key {
            Some(key) => {
                let identity = Identity::from_parts(cert.clone(), key.to_vec());
                match identity.check() {
                    Ok(()) => Some((identity, key)),
                    // A damaged file left beside a finished move: the
                    // store's key counts.
                    Err(e) if marker.as_ref().is_some_and(|m| !m.pending) => {
                        warn!("ignoring identity.key, left beside a key in a store: {e}");
                        leftover = true;
                        None
                    }
                    Err(e) => return Err(e),
                }
            }
            None => None,
        };
        let Some((identity, file_key)) = file else {
            let Some(Marker { kind, pending, .. }) = marker else {
                return Err(Error::Identity(format!(
                    "{} has only one of identity.key and identity.crt; refusing to create a new identity",
                    home.display()
                )));
            };
            let key = from_store(store, kind, id)?;
            let identity = Identity::from_parts(cert, key.to_vec());
            identity.check().map_err(|_| Error::KeyUnreadable {
                store: kind.name(),
                reason: "it does not belong to identity.crt".into(),
            })?;
            if migrate && pending {
                write_done(home, kind)?;
            }
            if migrate && leftover {
                fs::remove_file(&key_path)?;
            }
            return Ok((identity, kind.name().into()));
        };
        let Some(store) = store else {
            return Ok((identity, IN_FILE.into()));
        };
        // A marker of another store: the file is the key, start over.
        let marked = marker.filter(|m| m.kind == store.kind());
        let storage = if migrate {
            move_key(home, store, id, &file_key, marked)?
        } else if marked.is_some() {
            moving(store.kind())
        } else {
            IN_FILE.into()
        };
        Ok((identity, storage))
    }

    /// Deletes the identity of `home` and every pairing, since peers know
    /// this device by it: the store's item (an error is only logged), the key
    /// file, the DPAPI blob, the marker, the certificate and `peers.json`.
    /// The caller holds the home lock.
    pub fn reset(home: &Path, store: Option<&dyn KeyStore>) -> Result<()> {
        if let (Some(store), Some(cert)) = (store, read_opt(&home.join(CERT_FILE))?)
            && let Err(e) = store.delete(DeviceId::from_cert(&cert))
        {
            warn!(
                "cannot delete the identity key from {}: {e}",
                store.kind().name()
            );
        }
        for name in [KEY_FILE, DPAPI_FILE, MARKER_FILE, CERT_FILE, "peers.json"] {
            match fs::remove_file(home.join(name)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }

    /// Checks that the key parses and belongs to the certificate.
    fn check(&self) -> Result<()> {
        rustls::sign::CertifiedKey::from_der(
            vec![self.cert.clone()],
            self.key_der(),
            &crate::tls::provider(),
        )
        .map(drop)
        .map_err(|e| Error::Identity(format!("identity key and certificate: {e}")))
    }

    pub fn id(&self) -> DeviceId {
        self.id
    }

    pub fn cert(&self) -> &CertificateDer<'static> {
        &self.cert
    }

    pub fn key_der(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(self.key.clone_key())
    }
}

fn moving(kind: StoreKind) -> String {
    format!("{IN_FILE}, moving to {}", kind.name())
}

/// The key that the marker places in a store of `kind`.
fn from_store(store: Option<&dyn KeyStore>, kind: StoreKind, id: DeviceId) -> Result<KeyBytes> {
    let unreadable = |reason| Error::KeyUnreadable {
        store: kind.name(),
        reason,
    };
    let store = store
        .filter(|s| s.kind() == kind)
        .ok_or_else(|| unreadable("this process does not use it".into()))?;
    store.available().map_err(unreadable)?;
    store
        .get(id)
        .map_err(unreadable)?
        .ok_or(Error::KeyLost { store: kind.name() })
}

/// One step of the move of `identity.key` into `store`; returns where the
/// key is. The file goes only once a later start read the same key back.
fn move_key(
    home: &Path,
    store: &dyn KeyStore,
    id: DeviceId,
    file_key: &[u8],
    marked: Option<Marker>,
) -> Result<String> {
    let kind = store.kind();
    if let Err(reason) = store.available() {
        return Ok(if marked.is_some() {
            format!("{} ({reason})", moving(kind))
        } else {
            format!("{IN_FILE} ({reason})")
        });
    }
    let epoch = store.epoch();
    if epoch.is_none() && store.needs_epoch() {
        let reason = "the boot ID cannot be read, so the move cannot be confirmed";
        debug!("the identity key stays in its file: {reason}");
        return Ok(if marked.is_some() {
            format!("{} ({reason})", moving(kind))
        } else {
            format!("{IN_FILE} ({reason})")
        });
    }
    if let Some(marker) = marked {
        // Pending since this epoch, or since one that cannot be compared now.
        if marker.pending && marker.epoch.is_some() && (epoch.is_none() || marker.epoch == epoch) {
            debug!(
                "the move into {} finishes after a restart of the computer",
                kind.name()
            );
            return Ok(format!(
                "{}, which finishes after a restart of the computer",
                moving(kind)
            ));
        }
        match store.get(id) {
            Ok(Some(stored)) if *stored == file_key => {
                write_done(home, kind)?;
                fs::remove_file(home.join(KEY_FILE))?;
                return Ok(kind.name().into());
            }
            Ok(found) => warn!(
                "{} {} the identity key it was given; giving it again",
                kind.name(),
                if found.is_some() {
                    "changed"
                } else {
                    "did not keep"
                }
            ),
            Err(e) => {
                warn!(
                    "cannot read the identity key back from {}: {e}",
                    kind.name()
                );
                return Ok(moving(kind));
            }
        }
    }
    match store.put(id, file_key) {
        Ok(()) => {
            let epoch = epoch.map_or_else(String::new, |e| format!(" {e}"));
            write_marker(home, &format!("{} pending{epoch}", kind.word()))?;
            Ok(moving(kind))
        }
        Err(e) => {
            warn!(
                "cannot put the identity key into {}: {e}; it stays in identity.key",
                kind.name()
            );
            Ok(format!("{IN_FILE} ({e})"))
        }
    }
}

/// What [`MARKER_FILE`] says: `<store>`, `<store> pending` or
/// `<store> pending <epoch>`.
struct Marker {
    kind: StoreKind,
    pending: bool,
    /// The store's epoch when the key was put.
    epoch: Option<String>,
}

/// `None` without a marker.
fn read_marker(home: &Path) -> Result<Option<Marker>> {
    let path = home.join(MARKER_FILE);
    let Some(bytes) = read_opt(&path)? else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&bytes);
    let words: Vec<&str> = text.split_whitespace().collect();
    let (word, pending, epoch) = match words[..] {
        [word] => (word, false, None),
        [word, "pending"] => (word, true, None),
        [word, "pending", epoch] => (word, true, Some(epoch.to_string())),
        _ => ("", false, None),
    };
    match StoreKind::ALL.into_iter().find(|k| k.word() == word) {
        Some(kind) => Ok(Some(Marker {
            kind,
            pending,
            epoch,
        })),
        None => Err(Error::InvalidFile {
            path,
            reason: format!(
                "expected `<store>`, `<store> pending` or `<store> pending <epoch>`, found {text:?}"
            ),
        }),
    }
}

/// Marks the move into a store of `kind` as done.
fn write_done(home: &Path, kind: StoreKind) -> Result<()> {
    write_marker(home, kind.word())
}

fn write_marker(home: &Path, line: &str) -> Result<()> {
    write_atomic(
        &home.join(MARKER_FILE),
        format!("{line}\n").as_bytes(),
        false,
    )
}

fn read_opt(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn base32_rfc4648_vectors() {
        let vectors = [
            ("", ""),
            ("f", "my"),
            ("fo", "mzxq"),
            ("foo", "mzxw6"),
            ("foob", "mzxw6yq"),
            ("fooba", "mzxw6ytb"),
            ("foobar", "mzxw6ytboi"),
        ];
        for (plain, encoded) in vectors {
            assert_eq!(base32_encode(plain.as_bytes()), encoded);
            assert_eq!(base32_decode(encoded).unwrap(), plain.as_bytes());
        }
        assert_eq!(base32_decode("mz"), None, "non-zero trailing bits");
        assert_eq!(base32_decode("MY"), None, "uppercase");
    }

    #[test]
    fn device_id_known_vector() {
        let id = DeviceId::from_cert(b"abc");
        let text = "xj4bnp4pahh6uqkbidpf3lrceoyagyndsylxvhfucd7wd4qacwwq";
        assert_eq!(id.to_string(), text);
        assert_eq!(text.parse::<DeviceId>().unwrap(), id);
        assert_eq!(id.short(), "xj4bnp4pahh6uqkb");
        assert!("xj4bnp4p".parse::<DeviceId>().is_err());
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<DeviceId>(&json).unwrap(), id);
    }

    #[test]
    fn prefix_resolution() {
        let a = DeviceId([0; 32]); // "aaaa..."
        let mut b_bytes = [0; 32];
        b_bytes[4] = 0xff; // "aaaaaa" then differs
        let b = DeviceId(b_bytes);
        let ids = [a, b];
        assert_eq!(DeviceId::resolve_prefix("aaaaaaa", ids).unwrap(), a);
        assert_eq!(
            DeviceId::resolve_prefix(&b.to_string()[..10], ids).unwrap(),
            b
        );
        assert!(matches!(
            DeviceId::resolve_prefix("aaaaaa", ids),
            Err(Error::AmbiguousPrefix(_))
        ));
        assert!(matches!(
            DeviceId::resolve_prefix("aaaa", ids),
            Err(Error::PrefixTooShort)
        ));
        assert!(matches!(
            DeviceId::resolve_prefix("zzzzzz", ids),
            Err(Error::UnknownDevice(_))
        ));
    }

    #[test]
    fn identity_persists_and_reloads() {
        let home = crate::temp_dir("identity");
        let first = Identity::load_or_create(&home).unwrap();
        let second = Identity::load_or_create(&home).unwrap();
        assert_eq!(first.id(), second.id());
        assert_eq!(first.id(), DeviceId::from_cert(first.cert()));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(home.join("identity.key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        fs::remove_file(home.join("identity.crt")).unwrap();
        assert!(matches!(
            Identity::load_or_create(&home),
            Err(Error::Identity(_))
        ));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn mismatched_key_is_rejected() {
        let home = crate::temp_dir("mismatch");
        Identity::load_or_create(&home).unwrap();
        let other = Identity::generate().unwrap();
        fs::write(home.join("identity.crt"), other.cert()).unwrap();
        assert!(matches!(
            Identity::load_or_create(&home),
            Err(Error::Identity(_))
        ));
        fs::remove_dir_all(home).unwrap();
    }

    /// An OS store in memory.
    #[derive(Default)]
    struct Fake(std::sync::Mutex<FakeState>);

    #[derive(Default)]
    struct FakeState {
        items: std::collections::HashMap<DeviceId, Vec<u8>>,
        /// Accepts items without keeping them.
        forgets: bool,
        /// Why it is unavailable.
        down: Option<String>,
        puts: usize,
        epoch: Option<String>,
        needs_epoch: bool,
    }

    impl Fake {
        fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
            self.0.lock().unwrap()
        }
    }

    impl KeyStore for Fake {
        fn kind(&self) -> StoreKind {
            StoreKind::SecretService
        }
        fn available(&self) -> Result<(), String> {
            self.state().down.clone().map_or(Ok(()), Err)
        }
        fn put(&self, device: DeviceId, key: &[u8]) -> Result<(), String> {
            let mut st = self.state();
            st.puts += 1;
            if !st.forgets {
                st.items.insert(device, key.to_vec());
            }
            Ok(())
        }
        fn get(&self, device: DeviceId) -> Result<Option<KeyBytes>, String> {
            Ok(self.state().items.get(&device).cloned().map(KeyBytes::new))
        }
        fn delete(&self, device: DeviceId) -> Result<(), String> {
            self.state().items.remove(&device);
            Ok(())
        }
        fn epoch(&self) -> Option<String> {
            self.state().epoch.clone()
        }
        fn needs_epoch(&self) -> bool {
            self.state().needs_epoch
        }
    }

    const STAYS: &str = "a file in the home, moving to Secret Service, which finishes after a restart of the computer";

    #[test]
    fn a_pending_epoch_that_cannot_be_compared_keeps_the_move_pending() {
        let home = crate::temp_dir("store-epoch-gone");
        let store = Fake::default();
        store.state().epoch = Some("boot-1".into());
        let (id, _) = start(&home, &store).unwrap();
        store.state().epoch = None;
        assert_eq!(start(&home, &store).unwrap(), (id, STAYS.into()));
        assert!(home.join("identity.key").exists());
        assert_eq!(
            marker(&home).as_deref(),
            Some("secret-service pending boot-1\n")
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_store_that_needs_an_epoch_moves_nothing_without_one() {
        let home = crate::temp_dir("store-no-epoch");
        let store = Fake::default();
        store.state().needs_epoch = true;
        let (id, at) = start(&home, &store).unwrap();
        assert_eq!(
            at,
            "a file in the home (the boot ID cannot be read, so the move cannot be confirmed)"
        );
        assert_eq!((store.state().puts, marker(&home)), (0, None));
        // Once it can be read the move starts, and waits for the next boot.
        store.state().epoch = Some("boot-1".into());
        start(&home, &store).unwrap();
        store.state().epoch = None;
        let (again, _) = start(&home, &store).unwrap();
        assert_eq!(again, id);
        assert!(home.join("identity.key").exists());
        store.state().epoch = Some("boot-2".into());
        assert_eq!(start(&home, &store).unwrap(), (id, "Secret Service".into()));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn the_move_waits_for_a_restart_of_the_computer() {
        let home = crate::temp_dir("store-epoch");
        let store = Fake::default();
        store.state().epoch = Some("boot-1".into());
        let (id, _) = start(&home, &store).unwrap();
        assert_eq!(
            marker(&home).as_deref(),
            Some("secret-service pending boot-1\n")
        );
        // The same boot: the provider may keep the key in memory only.
        let (again, at) = start(&home, &store).unwrap();
        assert_eq!(again, id);
        assert_eq!(
            at,
            "a file in the home, moving to Secret Service, which finishes after a restart of the computer"
        );
        assert!(home.join("identity.key").exists());
        assert_eq!(store.state().puts, 1);

        store.state().epoch = Some("boot-2".into());
        assert_eq!(start(&home, &store).unwrap(), (id, "Secret Service".into()));
        assert!(!home.join("identity.key").exists());
        assert_eq!(marker(&home).as_deref(), Some("secret-service\n"));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_pending_marker_without_an_epoch_completes_as_before() {
        let home = crate::temp_dir("store-old-marker");
        let store = Fake::default();
        let (id, _) = start(&home, &store).unwrap();
        assert_eq!(marker(&home).as_deref(), Some("secret-service pending\n"));
        // A version that knows epochs starts on the same boot.
        store.state().epoch = Some("boot-1".into());
        assert_eq!(start(&home, &store).unwrap(), (id, "Secret Service".into()));
        assert!(!home.join("identity.key").exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_damaged_file_left_beside_a_moved_key_gives_way_to_the_store() {
        let (home, store, id) = moved("store-damaged");
        let other = Identity::generate().unwrap();
        let other_key = other.key.secret_pkcs8_der().to_vec();
        for leftover in [b"not a key".to_vec(), other_key] {
            fs::write(home.join("identity.key"), &leftover).unwrap();
            assert_eq!(start(&home, &store).unwrap(), (id, "Secret Service".into()));
            assert!(!home.join("identity.key").exists());
        }
        // Without the store's key the leftover stays, and the start fails.
        fs::write(home.join("identity.key"), b"not a key").unwrap();
        store.delete(id).unwrap();
        assert!(matches!(start(&home, &store), Err(Error::KeyLost { .. })));
        assert!(home.join("identity.key").exists());
        fs::remove_dir_all(home).unwrap();
    }

    fn start(home: &Path, store: &Fake) -> Result<(DeviceId, String)> {
        Identity::load(home, Some(store), true).map(|(identity, at)| (identity.id(), at))
    }

    fn marker(home: &Path) -> Option<String> {
        fs::read_to_string(home.join(MARKER_FILE)).ok()
    }

    /// A home whose key the store holds, after two starts.
    fn moved(tag: &str) -> (PathBuf, Fake, DeviceId) {
        let home = crate::temp_dir(tag);
        let store = Fake::default();
        let (id, _) = start(&home, &store).unwrap();
        start(&home, &store).unwrap();
        (home, store, id)
    }

    #[test]
    fn key_moves_into_the_store_over_two_starts() {
        let home = crate::temp_dir("store-move");
        let store = Fake::default();
        let (id, at) = start(&home, &store).unwrap();
        assert_eq!(at, "a file in the home, moving to Secret Service");
        assert_eq!(marker(&home).as_deref(), Some("secret-service pending\n"));
        assert!(home.join("identity.key").exists(), "kept until read back");

        let (again, at) = start(&home, &store).unwrap();
        assert_eq!((again, at.as_str()), (id, "Secret Service"));
        assert_eq!(marker(&home).as_deref(), Some("secret-service\n"));
        assert!(!home.join("identity.key").exists());

        let (third, at) = start(&home, &store).unwrap();
        assert_eq!((third, at.as_str()), (id, "Secret Service"));
        assert_eq!(store.state().puts, 1);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_store_that_does_not_keep_the_key_never_gets_the_file_deleted() {
        let home = crate::temp_dir("store-forgets");
        let store = Fake::default();
        store.state().forgets = true;
        let (id, _) = start(&home, &store).unwrap();
        for _ in 0..2 {
            let (again, at) = start(&home, &store).unwrap();
            assert_eq!(again, id);
            assert_eq!(at, "a file in the home, moving to Secret Service");
            assert_eq!(marker(&home).as_deref(), Some("secret-service pending\n"));
            assert!(home.join("identity.key").exists());
        }
        assert_eq!(store.state().puts, 3, "given again at every start");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_store_that_cannot_be_used_leaves_the_key_in_the_file() {
        let home = crate::temp_dir("store-down");
        let store = Fake::default();
        store.state().down = Some("no Secret Service runs".into());
        let (id, at) = start(&home, &store).unwrap();
        assert_eq!(at, "a file in the home (no Secret Service runs)");
        assert_eq!(marker(&home), None);
        // It comes back: the move starts.
        store.state().down = None;
        let (again, _) = start(&home, &store).unwrap();
        assert_eq!(again, id);
        assert_eq!(marker(&home).as_deref(), Some("secret-service pending\n"));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_lost_key_and_an_unreadable_store_fail_differently() {
        let (home, store, id) = moved("store-lost");
        let cert = fs::read(home.join("identity.crt")).unwrap();

        store.state().down = Some("the keyring stayed locked".into());
        match start(&home, &store) {
            Err(Error::KeyUnreadable { store, reason }) => {
                assert_eq!(store, "Secret Service");
                assert_eq!(reason, "the keyring stayed locked");
            }
            other => panic!("{other:?}"),
        }
        store.state().down = None;
        assert!(matches!(
            Identity::load(&home, None, true),
            Err(Error::KeyUnreadable { .. })
        ));
        store.delete(id).unwrap();
        assert!(matches!(
            start(&home, &store),
            Err(Error::KeyLost {
                store: "Secret Service"
            })
        ));
        // Never a new identity in its place.
        assert_eq!(fs::read(home.join("identity.crt")).unwrap(), cert);
        assert!(!home.join("identity.key").exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_file_left_beside_a_moved_key_goes_once_it_matches() {
        let (home, store, id) = moved("store-leftover");
        let key = store.get(id).unwrap().unwrap();
        // A crash between writing the marker and deleting the file.
        fs::write(home.join("identity.key"), &*key).unwrap();
        assert_eq!(start(&home, &store).unwrap(), (id, "Secret Service".into()));
        assert!(!home.join("identity.key").exists());

        // The store lost it meanwhile: the file is the key, given again.
        fs::write(home.join("identity.key"), &*key).unwrap();
        store.delete(id).unwrap();
        let (again, at) = start(&home, &store).unwrap();
        assert_eq!(again, id);
        assert_eq!(at, "a file in the home, moving to Secret Service");
        assert!(home.join("identity.key").exists());
        assert_eq!(marker(&home).as_deref(), Some("secret-service pending\n"));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn loading_without_migrating_moves_and_deletes_nothing() {
        let home = crate::temp_dir("store-id");
        let store = Fake::default();
        let (id, at) = Identity::load(&home, Some(&store), false).unwrap();
        assert_eq!(at, "a file in the home");
        assert_eq!(store.state().puts, 0);
        assert_eq!(marker(&home), None);

        start(&home, &store).unwrap();
        let (again, at) = Identity::load(&home, Some(&store), false).unwrap();
        assert_eq!(again.id(), id.id());
        assert_eq!(at, "a file in the home, moving to Secret Service");
        assert!(home.join("identity.key").exists());
        assert_eq!(marker(&home).as_deref(), Some("secret-service pending\n"));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn reset_removes_the_identity_and_every_pairing() {
        let (home, store, id) = moved("store-reset");
        fs::write(home.join("peers.json"), b"{}").unwrap();
        Identity::reset(&home, Some(&store)).unwrap();
        assert!(store.get(id).unwrap().is_none());
        for name in ["identity.crt", "identity.key.where", "peers.json"] {
            assert!(!home.join(name).exists(), "{name}");
        }
        let (new, _) = start(&home, &store).unwrap();
        assert_ne!(new, id);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_marker_with_an_unknown_store_is_refused() {
        let home = crate::temp_dir("store-marker");
        Identity::load_or_create(&home).unwrap();
        fs::write(home.join(MARKER_FILE), "vault\n").unwrap();
        assert!(matches!(
            Identity::load_or_create(&home),
            Err(Error::InvalidFile { .. })
        ));
        fs::remove_dir_all(home).unwrap();
    }
}
