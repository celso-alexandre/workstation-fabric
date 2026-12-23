//! Network core of Workstation Fabric: identity, trust store, wire protocol,
//! TLS, pairing, discovery, the node runtime and the platform-independent
//! software KVM logic, and the local control channel between the service and
//! its clients. See `docs/ARCHITECTURE.md`
//! and `docs/PROTOCOL.md`.

pub mod audio;
pub mod clip;
pub mod context;
pub mod control;
pub mod ddc;
pub mod desktop;
pub mod discovery;
pub mod files;
pub mod identity;
pub mod keymap;
pub mod kvm;
pub mod lan;
mod node;
pub mod pairing;
pub mod platform;
pub mod protocol;
pub mod tls;
pub mod topology;
pub mod trust;
pub mod video;

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

pub use discovery::DiscoveredPeer;
pub use identity::{DeviceId, Identity};
pub use node::{
    AudioRole, AudioStats, AudioStatus, Clipboard, ContextStatus, ContextsStatus, ControlRole,
    DEFAULT_PORT, DisplayRole, DisplayState, DisplayStats, DisplayStatus, FilesStatus, Node,
    NodeConfig, NodeEvent, PeerStatus, SessionInfo, Timeouts, WolStatus, device_name, format_mac,
    parse_mac,
};
pub use pairing::PendingPairing;
pub use platform::PlatformInfo;
pub use trust::{Capability, PairedPeer, TrustStore};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("a node is already running with home {0}")]
    AlreadyRunning(PathBuf),
    #[error("address {0} is already in use")]
    AddrInUse(SocketAddr),
    #[error("{0} is not an address of the local network")]
    NotLocal(SocketAddr),
    /// See [`video::Presented::Dismissed`].
    #[error("the window was closed")]
    WindowClosed { forget: bool },
    #[error("invalid file {path}: {reason}")]
    InvalidFile { path: PathBuf, reason: String },
    #[error("identity error: {0}")]
    Identity(String),
    /// The marker places the identity key in a store that has no item for
    /// it. Never followed by a new identity without `wsf identity reset`.
    #[error(
        "the identity key of this device is missing from the {store}; `wsf identity reset --yes` makes a new identity, and every paired device must then be paired again"
    )]
    KeyLost { store: &'static str },
    /// The store that holds the identity key cannot be read now.
    #[error("cannot read the identity key from the {store}: {reason}")]
    KeyUnreadable { store: &'static str, reason: String },
    #[error("TLS error: {0}")]
    Tls(#[from] rustls::Error),
    #[error("cannot connect: {0}")]
    Connect(#[from] quinn::ConnectError),
    #[error("connection error: {0}")]
    Connection(quinn::ConnectionError),
    #[error("the peer speaks an incompatible protocol version")]
    IncompatibleVersion,
    #[error("the peer refused the connection: not paired")]
    Unauthorized,
    #[error("reached device {found}, expected {expected}")]
    WrongPeer { expected: DeviceId, found: DeviceId },
    #[error("superseded by another session to the same peer")]
    Duplicate,
    #[error("the peer has no pairing window open")]
    PairingClosed,
    #[error("pairing rejected")]
    PairingRejected,
    #[error("pairing failed: {0}")]
    PairingFailed(String),
    #[error("a pairing window is already open")]
    PairingBusy,
    #[error("connection closed by peer: {0}")]
    Closed(String),
    #[error("timed out")]
    Timeout,
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("no known device matches {0:?}")]
    UnknownDevice(String),
    #[error("more than one device matches {0:?}")]
    AmbiguousPrefix(String),
    #[error(
        "a device ID prefix needs at least {} characters",
        identity::MIN_PREFIX
    )]
    PrefixTooShort,
    #[error("not connected to {0}")]
    NotConnected(DeviceId),
    #[error("discovery error: {0}")]
    Discovery(String),
    #[error("configuration error: {0}")]
    Config(String),
    #[error("not supported on this platform: {0}")]
    Unsupported(String),
    #[error("input injection failed: {0}")]
    Injection(String),
    #[error("cannot control: {0}")]
    Control(String),
    #[error("video error: {0}")]
    Video(String),
    #[error("audio error: {0}")]
    Audio(String),
    /// Never carries clipboard content.
    #[error("clipboard error: {0}")]
    Clipboard(String),
    /// The local service refused a request, or a reply carried its error.
    #[error("{0}")]
    Service(String),
    /// A desktop adapter's call failed; the text says why in plain words.
    #[error("{0}")]
    Desktop(String),
    /// A camera, or the virtual camera, cannot be used; `why` says it in plain
    /// words.
    #[error("{why}")]
    Camera { problem: CameraProblem, why: String },
}

/// What a peer is told about a camera that cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraProblem {
    /// Another program uses it.
    Busy,
    /// The privacy settings of the OS block it, or ask about it.
    Blocked,
    Other,
}

impl Error {
    /// A camera problem of no special kind.
    pub fn camera(why: impl Into<String>) -> Error {
        Error::Camera {
            problem: CameraProblem::Other,
            why: why.into(),
        }
    }
}

impl From<quinn::ConnectionError> for Error {
    fn from(e: quinn::ConnectionError) -> Self {
        use protocol::close;
        use quinn::ConnectionError as CE;
        match &e {
            CE::ApplicationClosed(c) => match c.error_code {
                close::UNAUTHORIZED => Error::Unauthorized,
                close::PAIRING_CLOSED => Error::PairingClosed,
                close::PAIRING_REJECTED => Error::PairingRejected,
                close::PAIRING_FAILED => Error::PairingFailed("closed by peer".into()),
                close::DUPLICATE => Error::Duplicate,
                close::PROTOCOL_ERROR => Error::Protocol("closed by peer".into()),
                code => Error::Closed(close::name(code).into()),
            },
            CE::ConnectionClosed(c) if c.error_code == protocol::no_application_protocol() => {
                Error::IncompatibleVersion
            }
            CE::TimedOut => Error::Timeout,
            _ => Error::Connection(e),
        }
    }
}

impl From<quinn::ReadExactError> for Error {
    fn from(e: quinn::ReadExactError) -> Self {
        match e {
            quinn::ReadExactError::FinishedEarly(_) => Error::Protocol("truncated frame".into()),
            quinn::ReadExactError::ReadError(e) => e.into(),
        }
    }
}

impl From<quinn::ReadError> for Error {
    fn from(e: quinn::ReadError) -> Self {
        match e {
            quinn::ReadError::ConnectionLost(e) => e.into(),
            e => Error::Protocol(e.to_string()),
        }
    }
}

impl From<quinn::WriteError> for Error {
    fn from(e: quinn::WriteError) -> Self {
        match e {
            quinn::WriteError::ConnectionLost(e) => e.into(),
            e => Error::Protocol(e.to_string()),
        }
    }
}

impl From<tokio::time::error::Elapsed> for Error {
    fn from(_: tokio::time::error::Elapsed) -> Self {
        Error::Timeout
    }
}

/// The node home: `explicit` (`--home`), else `WSF_HOME`, else
/// `workstation-fabric` in the platform data directory. `None` if none of them
/// is set.
pub fn home_dir(explicit: Option<PathBuf>) -> Option<PathBuf> {
    let non_empty = |key| {
        std::env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(home) = explicit.or_else(|| non_empty("WSF_HOME")) {
        return Some(home);
    }
    let base = if cfg!(windows) {
        non_empty("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        non_empty("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        non_empty("XDG_DATA_HOME").or_else(|| non_empty("HOME").map(|h| h.join(".local/share")))
    };
    base.map(|b| b.join("workstation-fabric"))
}

/// Takes the exclusive instance lock of a node home. The lock is held until
/// the returned file is dropped.
pub fn lock_home(home: &Path) -> Result<File> {
    fs::create_dir_all(home)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("wsf.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(Error::AlreadyRunning(home.to_path_buf())),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Takes the app's single-instance lock of a node home (`app.lock`): `None`
/// while an app holds it. `wsf update` takes it too, so that it never
/// replaces files under a running app. Held until the file is dropped.
pub fn lock_app(home: &Path) -> std::io::Result<Option<File>> {
    fs::create_dir_all(home)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("app.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

/// Writes a file atomically: temporary file in the same directory, then
/// rename. `private` files get mode 0600 on Unix.
pub fn write_atomic(path: &Path, data: &[u8], private: bool) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = dir.join(format!(".{file_name}.tmp"));
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut file = options.open(&tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Reads a JSON file, `None` if it does not exist.
pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| Error::InvalidFile {
                path: path.to_path_buf(),
                reason: e.to_string(),
            }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut data = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    data.push(b'\n');
    write_atomic(path, &data, false)
}

/// Seconds since the Unix epoch.
pub(crate) fn unix_now() -> u64 {
    unix_ms() / 1000
}

/// Milliseconds since the Unix epoch.
pub(crate) fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
pub(crate) fn temp_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "wsf-unit-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_is_exclusive() {
        let home = temp_dir("lock");
        let first = lock_home(&home).unwrap();
        assert!(matches!(lock_home(&home), Err(Error::AlreadyRunning(_))));
        // The app's lock is another file: an app and a service run side by side.
        let app = lock_app(&home).unwrap().unwrap();
        assert!(lock_app(&home).unwrap().is_none());
        drop(first);
        lock_home(&home).unwrap();
        drop(app);
        assert!(lock_app(&home).unwrap().is_some());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn atomic_write_replaces() {
        let home = temp_dir("atomic");
        let path = home.join("x.json");
        write_atomic(&path, b"one", false).unwrap();
        write_atomic(&path, b"two", true).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert!(!home.join(".x.json.tmp").exists());
        fs::remove_dir_all(home).unwrap();
    }
}
