//! The updater's trust core: whether a newer release exists, which of its files replaces this
//! copy, and whether that file is the one the release signed (docs/SECURITY.md, "Updates";
//! DECISIONS.md D41). It goes online only when the user asks, through a [`Transport`], and
//! returns a file's bytes only after they passed [`verify`]; [`install`] replaces this copy
//! with them.

#[cfg(feature = "online")]
mod http;
#[cfg(not(feature = "online"))]
#[path = "offline.rs"]
mod http;
pub mod install;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use minisign_verify::{Error, PublicKey, Signature};
use serde::{Deserialize, Serialize};

pub use http::Https;

/// The public key of the release signing key, key id D422220B8C9CB51D: the second line of
/// minisign's `.pub` file. Made on 2026-12-19; an empty key would refuse every file.
pub const PUBLIC_KEY: &str = "RWQdtZyMCyIi1AE5I7z77QORDulRghNpW31WWhuGKPGosuXeimWWff9m";
pub const ONLINE: bool = cfg!(feature = "online");
/// The running version.
pub const INSTALLED: &str = env!("CARGO_PKG_VERSION");
/// The target this copy was built for, as release files name it. Empty for a target the
/// project does not publish.
pub const TARGET: &str = if cfg!(all(
    target_os = "windows",
    target_env = "msvc",
    target_arch = "x86_64"
)) {
    WINDOWS
} else if cfg!(all(
    target_os = "linux",
    target_env = "gnu",
    target_arch = "x86_64"
)) {
    LINUX
} else if cfg!(all(
    target_os = "linux",
    target_env = "gnu",
    target_arch = "aarch64"
)) {
    LINUX_ARM
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    MAC
} else {
    ""
};
const WINDOWS: &str = "x86_64-pc-windows-msvc";
const LINUX: &str = "x86_64-unknown-linux-gnu";
const LINUX_ARM: &str = "aarch64-unknown-linux-gnu";
const MAC: &str = "aarch64-apple-darwin";

/// The feed of the latest release. GitHub redirects it to the release's own copy.
pub const FEED: &str =
    "https://github.com/gabaeba/workstation-fabric/releases/latest/download/latest.json";
const RELEASES: &str = "https://github.com/gabaeba/workstation-fabric/releases/download";
/// The hosts a redirect may lead to: github.com, and where GitHub serves release files from
/// (the chain traced on 2026-12-18 ends there).
const HOSTS: [&str; 2] = ["github.com", "release-assets.githubusercontent.com"];
const REDIRECTS: usize = 3;

pub const NO_KEY: &str = "no signing key is built into this copy";
pub const NOT_FROM_A_RELEASE: &str = "not installed from a release; updates are unavailable";

/// Where a release package puts its `install-kind` marker, from the folder of the running
/// executable, first found wins: beside it (the Windows setup, the archives), in
/// `lib/wsf-app` (the `.deb` and the AppImage), in the bundle's `Resources` (macOS). The
/// release tool's `marker_places` lists the same.
const MARKERS: [&str; 3] = [
    "install-kind",
    "../lib/wsf-app/install-kind",
    "../Resources/install-kind",
];

/// Longest release notes kept.
const MAX_NOTES: usize = 8 << 10;
/// A minisign signature file is about 300 bytes.
const MAX_SIGNATURE: usize = 1 << 10;
/// Longest text from the network quoted in an error.
const MAX_QUOTE: usize = 200;

/// How much one answer may hold and how long one request may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cap {
    pub bytes: usize,
    pub time: Duration,
}

/// The feed: 64 KiB in 30 s.
pub const FEED_CAP: Cap = Cap {
    bytes: 64 << 10,
    time: Duration::from_secs(30),
};
/// A release file: 128 MiB in 10 minutes.
pub const FILE_CAP: Cap = Cap {
    bytes: 128 << 20,
    time: Duration::from_secs(600),
};

impl Cap {
    /// The error for an answer larger than the cap.
    pub fn too_large(self) -> String {
        if self.bytes >= 1 << 20 {
            format!("the answer is larger than {} MiB", self.bytes >> 20)
        } else {
            format!("the answer is larger than {} KiB", self.bytes >> 10)
        }
    }
}

/// One answer, redirects not followed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    /// The `Location` header.
    pub location: Option<String>,
    /// At most the cap's bytes; empty for a redirect.
    pub body: Vec<u8>,
}

/// One HTTPS GET without following redirects. A body over `cap.bytes` is an error, counted
/// while reading.
pub trait Transport {
    fn get(&self, url: &str, cap: Cap) -> Result<Response, String>;
}

/// `x.y.z` with plain numbers: digits only, no leading zeros. The only versions the release
/// tool publishes.
pub fn plain_version(text: &str) -> Option<[u64; 3]> {
    let mut parts = text.split('.');
    let mut version = [0; 3];
    for slot in &mut version {
        let part = parts.next()?;
        if part.is_empty()
            || !part.bytes().all(|b| b.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    parts.next().is_none().then_some(version)
}

/// The address of one file of release `version`. `None` unless the version is plain x.y.z and
/// the name is a plain file name.
pub fn package_url(version: &str, asset: &str) -> Option<String> {
    let safe = !asset.is_empty()
        && !asset.starts_with('.')
        && asset
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    (plain_version(version).is_some() && safe).then(|| format!("{RELEASES}/v{version}/{asset}"))
}

fn is_bidi(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// `text` without control characters (except newlines, when `newlines`) and bidi controls,
/// cut at `max` bytes on a character boundary.
fn clean(text: &str, newlines: bool, max: usize) -> String {
    let mut out: String = text
        .chars()
        .filter(|&c| (newlines && c == '\n') || !(c.is_control() || is_bidi(c)))
        .collect();
    out.truncate(out.floor_char_boundary(max));
    out
}

/// Network text quoted in an error: one line, short.
fn quote(text: &str) -> String {
    clean(text, false, MAX_QUOTE)
}

/// What the feed says about the latest release.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Feed {
    pub version: String,
    /// The `YYYY-MM-DD` the release was published, when the feed says.
    pub day: Option<String>,
    /// Plain text, cleaned and cut at 8 KiB.
    pub notes: String,
    /// Asset name to the text of its minisign signature file. Unverified until the asset is.
    #[serde(skip)]
    pub signatures: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct RawFeed {
    version: String,
    #[serde(default)]
    pub_date: Option<String>,
    #[serde(default)]
    notes: String,
    signatures: BTreeMap<String, String>,
}

/// The day of a `pub_date`: its first ten characters when they read `YYYY-MM-DD` and the rest
/// is empty or a time (`T...`).
fn day(date: &str) -> Option<String> {
    let b = date.as_bytes();
    let shape = b.len() >= 10
        && b[..10].iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
        && matches!(b.get(10), None | Some(b'T'));
    shape.then(|| date[..10].to_string())
}

/// Reads `latest.json`: `{"version", "pub_date", "notes", "signatures": {asset: minisig}}`.
/// Unknown fields are ignored.
pub fn feed(body: &[u8]) -> Result<Feed, String> {
    if body.len() > FEED_CAP.bytes {
        return Err("the feed is larger than 64 KiB".into());
    }
    let raw: RawFeed = serde_json::from_slice(body)
        .map_err(|e| format!("the feed is unreadable: {}", quote(&e.to_string())))?;
    if plain_version(&raw.version).is_none() {
        return Err(format!(
            "the feed's version {:?} is not x.y.z",
            quote(&raw.version)
        ));
    }
    if let Some((name, _)) = raw.signatures.iter().find(|(_, s)| s.len() > MAX_SIGNATURE) {
        return Err(format!(
            "the feed's signature for {:?} is larger than 1 KiB",
            quote(name)
        ));
    }
    Ok(Feed {
        version: raw.version,
        day: raw.pub_date.as_deref().and_then(day),
        notes: clean(&raw.notes, true, MAX_NOTES),
        signatures: raw.signatures,
    })
}

/// The address a redirect from `from` leads to: an absolute `https://` address on one of
/// [`HOSTS`], or a path (one leading `/`) on the host of `from`. Anything else is refused.
fn redirect(from: &str, location: Option<&str>) -> Result<String, String> {
    let location = location.ok_or("redirected without an address; not followed")?;
    if !location.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(
            "redirected to an address with spaces or control characters; not followed".into(),
        );
    }
    if location.starts_with('/') && !location.starts_with("//") {
        // `from` is an address this crate built or followed: `https://host/...`.
        let host = from
            .strip_prefix("https://")
            .and_then(|r| r.split('/').next())
            .ok_or("redirected from an address that is not https; not followed")?;
        return Ok(format!("https://{host}{location}"));
    }
    let (scheme, rest) = location
        .split_once("://")
        .unwrap_or(("", location.trim_start_matches('/')));
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if scheme == "https" && HOSTS.contains(&host) && rest[host.len()..].starts_with('/') {
        return Ok(location.to_string());
    }
    let shown = match scheme {
        "https" | "" => host.to_string(),
        _ => format!("{scheme}://{host}"),
    };
    Err(format!("redirected to {}; not followed", quote(&shown)))
}

/// GETs `url` through `transport`, following at most 3 redirects as [`redirect`] allows.
pub fn fetch<T: Transport + ?Sized>(
    transport: &T,
    url: &str,
    cap: Cap,
) -> Result<Response, String> {
    let mut url = url.to_string();
    let mut redirects = 0;
    loop {
        let r = transport.get(&url, cap)?;
        if !matches!(r.status, 301 | 302 | 303 | 307 | 308) {
            return Ok(r);
        }
        redirects += 1;
        if redirects > REDIRECTS {
            return Err(format!("more than {REDIRECTS} redirects; not followed"));
        }
        url = redirect(&url, r.location.as_deref())?;
    }
}

/// How this copy was installed, from the marker its package carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Nsis,
    Deb,
    Rpm,
    Pacman,
    AppImage,
    App,
    Archive,
}

impl Kind {
    pub const ALL: [Self; 7] = [
        Self::Nsis,
        Self::Deb,
        Self::Rpm,
        Self::Pacman,
        Self::AppImage,
        Self::App,
        Self::Archive,
    ];

    /// The word in the marker.
    pub fn id(self) -> &'static str {
        match self {
            Self::Nsis => "nsis",
            Self::Deb => "deb",
            Self::Rpm => "rpm",
            Self::Pacman => "pacman",
            Self::AppImage => "appimage",
            Self::App => "app",
            Self::Archive => "archive",
        }
    }

    /// Name for people.
    pub fn title(self) -> &'static str {
        match self {
            Self::Nsis => "Windows setup",
            Self::Deb => "Debian package",
            Self::Rpm => "RPM package",
            Self::Pacman => "Arch package",
            Self::AppImage => "AppImage",
            Self::App => "macOS app",
            Self::Archive => "archive",
        }
    }

    /// The system's package manager that owns a copy of this kind; the updater replaces the others
    /// itself.
    pub fn manager(self) -> Option<&'static str> {
        match self {
            Self::Deb => Some("apt"),
            Self::Rpm => Some("dnf"),
            Self::Pacman => Some("pacman"),
            Self::Nsis | Self::AppImage | Self::App | Self::Archive => None,
        }
    }

    /// The kind a marker's word names, if any.
    pub fn from_id(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.id() == word)
    }
}

/// The running executable, for [`install_kind`]. Links are resolved on unix only: on Windows
/// `canonicalize` gives a `\\?\` path, in which `..` is not resolved.
pub fn running_exe() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if cfg!(unix) {
        std::fs::canonicalize(exe)
    } else {
        Ok(exe)
    }
}

/// The kind of install the running executable `exe` belongs to. The first marker found
/// decides; none, or one with another word in it, means this copy cannot update itself.
pub fn install_kind(exe: &Path) -> Result<Kind, String> {
    let dir = exe.parent().ok_or(NOT_FROM_A_RELEASE)?;
    let marker = MARKERS
        .iter()
        .find_map(|m| std::fs::read_to_string(dir.join(m)).ok())
        .ok_or(NOT_FROM_A_RELEASE)?;
    Kind::from_id(marker.trim()).ok_or_else(|| NOT_FROM_A_RELEASE.into())
}

/// The release file that replaces a copy of this kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Asset {
    /// The updater downloads and checks this file.
    Download { name: String },
    /// The system's package manager owns the installed package: the updater only says where the
    /// file is and what to run.
    Notice {
        /// [`Kind::manager`].
        manager: &'static str,
        name: String,
        url: String,
        command: String,
    },
}

/// The file of release `version` for a copy of `kind` built for `target`, with the names the
/// release tool publishes (`TARGETS` in crates/xtask). A kind that `target` has no package of
/// has none.
pub fn asset(kind: Kind, target: &str, version: &str) -> Result<Asset, String> {
    let name = match (kind, target) {
        (Kind::Nsis, WINDOWS) => format!("workstation-fabric_{version}_x64-setup.exe"),
        (Kind::AppImage, LINUX) => format!("workstation-fabric_{version}_amd64.AppImage"),
        // Both the .dmg and the .app.tar.gz install an `app`; it updates from the latter.
        (Kind::App, MAC) => format!("workstation-fabric_{version}_aarch64.app.tar.gz"),
        (Kind::Archive, WINDOWS) => format!("workstation-fabric-{version}-{target}.zip"),
        (Kind::Archive, LINUX | LINUX_ARM | MAC) => {
            format!("workstation-fabric-{version}-{target}.tar.gz")
        }
        (Kind::Deb | Kind::Rpm | Kind::Pacman, LINUX) => {
            // Not `rpm -U`, which Fedora 45 lets install only signed packages.
            let suse = Path::new("/usr/bin/zypper").exists();
            let (manager, command, name) = match kind {
                Kind::Rpm if suse => (
                    "zypper",
                    "zypper install --allow-unsigned-rpm",
                    format!("workstation-fabric-{version}-1.x86_64.rpm"),
                ),
                Kind::Rpm => (
                    "dnf",
                    "dnf install",
                    format!("workstation-fabric-{version}-1.x86_64.rpm"),
                ),
                Kind::Pacman => (
                    "pacman",
                    "pacman -U",
                    format!("workstation-fabric-{version}-1-x86_64.pkg.tar.zst"),
                ),
                _ => (
                    "apt",
                    "apt install",
                    format!("workstation-fabric_{version}_amd64.deb"),
                ),
            };
            let url = package_url(version, &name)
                .ok_or_else(|| format!("{} is not a release version", quote(version)))?;
            let command = format!("sudo {command} ./{name}");
            return Ok(Asset::Notice {
                manager,
                name,
                url,
                command,
            });
        }
        _ => {
            return Err(format!(
                "there is no {} release file for {}; updates are unavailable",
                kind.title(),
                if target.is_empty() {
                    "this system"
                } else {
                    target
                }
            ));
        }
    };
    Ok(Asset::Download { name })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    Newer,
    UpToDate,
    NothingNewer,
}

/// Only a plain version strictly greater than the installed one is an update.
fn decide(installed: &str, offered: &str) -> Decision {
    match (plain_version(installed), plain_version(offered)) {
        (Some(i), Some(o)) if o > i => Decision::Newer,
        (Some(i), Some(o)) if o == i => Decision::UpToDate,
        _ => Decision::NothingNewer,
    }
}

/// What the feed says, compared with the installed version.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Latest {
    /// The latest release publishes no feed (HTTP 404 or 410): releases before the updater
    /// have none.
    NoInformation,
    UpToDate {
        version: String,
    },
    /// The feed names an older version: nothing is downloaded.
    NothingNewer {
        version: String,
    },
    Newer(Feed),
    Failed {
        why: String,
    },
}

/// Asks the feed and compares its version with `installed`.
pub fn latest<T: Transport + ?Sized>(transport: &T, installed: &str) -> Latest {
    let r = match fetch(transport, FEED, FEED_CAP) {
        Ok(r) => r,
        Err(why) => return Latest::Failed { why },
    };
    match r.status {
        200 => {}
        404 | 410 => return Latest::NoInformation,
        status => {
            return Latest::Failed {
                why: format!("HTTP {status}"),
            };
        }
    }
    let feed = match feed(&r.body) {
        Ok(feed) => feed,
        Err(why) => return Latest::Failed { why },
    };
    match decide(installed, &feed.version) {
        Decision::Newer => Latest::Newer(feed),
        Decision::UpToDate => Latest::UpToDate {
            version: feed.version,
        },
        Decision::NothingNewer => Latest::NothingNewer {
            version: feed.version,
        },
    }
}

fn unsigned(asset: &str) -> String {
    format!("the release does not sign {asset}")
}

/// Whether `bytes` are the file `asset` as the release signed it: the feed's signature for
/// that name verifies with `public_key` over the complete bytes, and its trusted comment, which
/// the signature covers too, is exactly `file:<asset>`. So a signature for another file,
/// version or format, by another key, or in minisign's legacy form is refused.
pub fn verify(feed: &Feed, asset: &str, bytes: &[u8], public_key: &str) -> Result<(), String> {
    if public_key.is_empty() {
        return Err(NO_KEY.into());
    }
    let key = PublicKey::from_base64(public_key)
        .map_err(|e| format!("the signing key built into this copy is unreadable: {e}"))?;
    let text = feed.signatures.get(asset).ok_or_else(|| unsigned(asset))?;
    let signature =
        Signature::decode(text).map_err(|_| format!("the signature for {asset} is unreadable"))?;
    key.verify(bytes, &signature, false).map_err(|e| match e {
        Error::UnexpectedKeyId => format!("{asset} was signed by another key"),
        Error::UnexpectedAlgorithm => {
            format!("{asset} is signed in a form this copy does not accept")
        }
        _ => format!("{asset} does not match its signature"),
    })?;
    let comment = signature.trusted_comment();
    if comment != format!("file:{asset}") {
        return Err(format!(
            "the signature is for {:?}, not for {asset}",
            quote(comment)
        ));
    }
    Ok(())
}

/// Downloads `asset` of the release `feed` names and returns its bytes only once they passed
/// [`verify`]. Nothing is asked without a key or a signature for the file.
pub fn download<T: Transport + ?Sized>(
    transport: &T,
    feed: &Feed,
    asset: &str,
    public_key: &str,
) -> Result<Vec<u8>, String> {
    if public_key.is_empty() {
        return Err(NO_KEY.into());
    }
    if !feed.signatures.contains_key(asset) {
        return Err(unsigned(asset));
    }
    let url = package_url(&feed.version, asset)
        .ok_or_else(|| format!("{} of {} has no address", quote(asset), feed.version))?;
    let r = fetch(transport, &url, FILE_CAP)?;
    if r.status != 200 {
        return Err(format!("{asset}: HTTP {}", r.status));
    }
    verify(feed, asset, &r.body, public_key)?;
    Ok(r.body)
}

/// What `wsf update` reports.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub installed: &'static str,
    pub kind: Option<Kind>,
    pub latest: Latest,
    /// The file that replaces this copy, when a newer release exists.
    pub asset: Option<Asset>,
    /// Why this copy cannot update itself.
    pub unavailable: Option<String>,
}

impl Report {
    /// The newer release and this copy's kind, when this copy can install it itself: a release
    /// file for it exists and nothing makes updates unavailable.
    pub fn installable(&self) -> Option<(&Feed, Kind)> {
        match (&self.latest, self.kind, &self.asset, &self.unavailable) {
            (Latest::Newer(feed), Some(kind), Some(Asset::Download { .. }), None) => {
                Some((feed, kind))
            }
            _ => None,
        }
    }
}

/// Reads the marker of `exe` and asks the feed. `public_key` is [`PUBLIC_KEY`].
pub fn report<T: Transport + ?Sized>(transport: &T, exe: &Path, public_key: &str) -> Report {
    let latest = latest(transport, INSTALLED);
    let (kind, mut unavailable) = match install_kind(exe) {
        Ok(kind) => (Some(kind), None),
        Err(why) => (None, Some(why)),
    };
    let mut file = None;
    if let (Latest::Newer(feed), Some(kind)) = (&latest, kind) {
        match asset(kind, TARGET, &feed.version) {
            Ok(a) => file = Some(a),
            Err(why) => unavailable = Some(why),
        }
    }
    // The package manager installs its packages; the updater checks no file for them.
    let managed = kind.and_then(Kind::manager).is_some();
    if unavailable.is_none() && !managed && public_key.is_empty() {
        unavailable = Some(NO_KEY.into());
    }
    Report {
        installed: INSTALLED,
        kind,
        latest,
        asset: file,
        unavailable,
    }
}

#[cfg(test)]
mod tests;
