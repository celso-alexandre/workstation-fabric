//! File transfer between paired devices (D65, D66): the name a received file
//! gets, the receiving folder's settings, the disk interface the platform
//! adapter implements and what a transfer reports. The node's part is in
//! `node::files`; see PROTOCOL.md, "Files".
//!
//! Rules: the receiver makes the leaf name itself from the peer's name with
//! [`leaf_name`], the same on every OS, and never uses anything else from the
//! peer for a path. Nothing here opens a received file.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::protocol::{FileFailure, FileRefusal};
use crate::{DeviceId, Result, read_json, write_json};

/// Longest leaf name made from a peer's name, in UTF-8 bytes.
pub const MAX_LEAF: usize = 200;
/// An extension this long or shorter survives the cut of a long name.
const MAX_KEPT_EXTENSION: usize = 16;
/// Numbered forms tried after the name itself: " (1)" to " (999)".
pub const MAX_NUMBER: u32 = 999;
/// Suffix of the file the data goes to until it is complete.
pub const PART_SUFFIX: &str = ".wsf-part";
/// The choices of the largest file a peer may send, in GB of 10^9 bytes.
pub const LIMITS_GB: [u32; 4] = [1, 4, 16, 64];
pub const DEFAULT_LIMIT_GB: u32 = 4;
/// Free space a received file must leave on its volume, after the bytes
/// still due to the other incoming transfers: 2 GB.
pub const KEEP_FREE: u64 = 2_000_000_000;
/// Incoming transfers running at once from one peer, and in all.
pub const MAX_INCOMING_PER_PEER: usize = 1;
pub const MAX_INCOMING: usize = 4;
/// Files waiting to be sent, to all peers together.
pub const MAX_WAITING: usize = 32;
/// Finished transfers kept for clients until cleared, also across a restart.
pub const MAX_FINISHED: usize = 100;
/// The settings file in the node home.
pub const SETTINGS_FILE: &str = "files.json";
/// The finished transfers in the node home.
pub const HISTORY_FILE: &str = "transfers.json";
/// A larger history file is not read.
const MAX_HISTORY_BYTES: u64 = 4 * 1024 * 1024;

/// The leaf name a received file gets from `name`, the peer's: control,
/// bidi and other format characters dropped; `/ \ : * ? " < > |` replaced
/// with `_`; leading and trailing dots and spaces stripped; a Windows device
/// name before the first dot gets a leading `_`; empty becomes `file`; at most
/// [`MAX_LEAF`] bytes, cut on a character boundary, keeping a short
/// extension. Never a path, never empty, the same on every OS.
pub fn leaf_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !c.is_control() && !is_format(*c) && !crate::protocol::invisible(*c))
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect();
    let leaf = trim_dots(&cleaned);
    if leaf.is_empty() {
        return "file".into();
    }
    // The rules apply to the name as it is after the cut, which can end a
    // name in `.url` or leave a device name as its stem; each fix keeps
    // within the cap and may need the other, so they run until neither
    // changes it.
    let mut leaf = cap(leaf);
    for _ in 0..4 {
        let before = leaf.clone();
        if explorer_reads(&leaf) {
            leaf = cap(&format!("{leaf}.txt"));
        }
        if is_reserved(&leaf) {
            leaf = cap(&format!("_{leaf}"));
        }
        if leaf == before {
            break;
        }
    }
    leaf
}

/// A file Windows Explorer parses when it only shows the folder: a shortcut or
/// folder setting whose icon path points at a peer's share makes Windows send
/// its sign-in hash there. Such names get `.txt` (on every OS: the folder may
/// be shared or synced to a Windows machine).
fn explorer_reads(leaf: &str) -> bool {
    let lower = leaf.to_lowercase();
    let extension = lower.rsplit_once('.').map(|(_, e)| e);
    matches!(lower.as_str(), "desktop.ini" | "autorun.inf")
        || matches!(
            extension,
            Some("url" | "scf" | "lnk" | "library-ms" | "searchconnector-ms")
        )
}

/// Zero-width, bidi and other invisible format characters.
fn is_format(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{061C}' | '\u{FEFF}')
}

fn trim_dots(text: &str) -> &str {
    text.trim_matches(['.', ' '])
}

/// A Windows device name as the part before the first dot, in any case,
/// `CONIN$` and `CONOUT$` included: Windows opens the device instead of a
/// file of that name.
fn is_reserved(leaf: &str) -> bool {
    let stem = leaf
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    let upper = stem.to_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let mut chars = upper.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    let digit = chars.next();
    (prefix == "COM" || prefix == "LPT")
        && chars.next().is_none()
        && digit.is_some_and(|d| d.is_ascii_digit() || matches!(d, '¹' | '²' | '³'))
}

/// At most [`MAX_LEAF`] bytes; a short extension stays.
fn cap(leaf: &str) -> String {
    if leaf.len() <= MAX_LEAF {
        return leaf.to_string();
    }
    let (stem, extension) = match leaf.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= MAX_KEPT_EXTENSION => {
            (stem, Some(ext))
        }
        _ => (leaf, None),
    };
    let room = MAX_LEAF - extension.map_or(0, |e| e.len() + 1);
    let stem = trim_dots(cut(stem, room));
    match extension {
        Some(ext) if !stem.is_empty() => format!("{stem}.{ext}"),
        _ => trim_dots(cut(leaf, MAX_LEAF)).to_string(),
    }
}

/// The longest start of `text` of at most `max` bytes.
fn cut(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `leaf` for `number` 0, else with ` (number)` before its extension.
pub fn numbered(leaf: &str, number: u32) -> String {
    if number == 0 {
        return leaf.to_string();
    }
    match leaf.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({number}).{ext}"),
        _ => format!("{leaf} ({number})"),
    }
}

/// What the node needs of the disk, from the platform adapter. Calls are
/// quick and made off the async runtime's threads where they could wait.
pub trait Disk: Send + Sync {
    /// Bytes the user may still write on the volume that holds `folder`.
    fn free_space(&self, folder: &Path) -> io::Result<u64>;
    /// Marks a received file as coming from another device (Windows: the
    /// Mark of the Web; macOS: the quarantine attribute), so the OS asks
    /// before opening it as for a download. A failure is logged, not fatal.
    fn mark(&self, file: &Path) -> io::Result<()>;
}

/// A disk that reports the free space it is told and records what it would
/// mark, touching nothing: the default of `NodeConfig::new`, for tests.
#[derive(Debug)]
pub struct StandInDisk {
    pub free: AtomicU64,
    pub marked: Mutex<Vec<PathBuf>>,
}

impl Default for StandInDisk {
    fn default() -> StandInDisk {
        StandInDisk {
            free: AtomicU64::new(u64::MAX),
            marked: Mutex::default(),
        }
    }
}

impl Disk for StandInDisk {
    fn free_space(&self, _: &Path) -> io::Result<u64> {
        Ok(self.free.load(Ordering::Relaxed))
    }

    fn mark(&self, file: &Path) -> io::Result<()> {
        let mut marked = self.marked.lock().unwrap_or_else(|e| e.into_inner());
        marked.push(file.to_path_buf());
        Ok(())
    }
}

/// What `files.json` holds. `folder: None` is the default folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSettings {
    #[serde(default)]
    pub folder: Option<PathBuf>,
    #[serde(default = "default_limit")]
    pub limit_gb: u32,
}

fn default_limit() -> u32 {
    DEFAULT_LIMIT_GB
}

impl Default for FileSettings {
    fn default() -> FileSettings {
        FileSettings {
            folder: None,
            limit_gb: DEFAULT_LIMIT_GB,
        }
    }
}

impl FileSettings {
    /// The defaults if the file does not exist. A folder that is not
    /// absolute and a limit that is not one of [`LIMITS_GB`] fall back to
    /// the defaults.
    pub fn load(home: &Path) -> Result<FileSettings> {
        let read: FileSettings = read_json(&home.join(SETTINGS_FILE))?.unwrap_or_default();
        Ok(FileSettings {
            folder: read.folder.filter(|f| f.is_absolute()),
            limit_gb: Some(read.limit_gb)
                .filter(|gb| LIMITS_GB.contains(gb))
                .unwrap_or(DEFAULT_LIMIT_GB),
        })
    }

    pub fn save(&self, home: &Path) -> Result<()> {
        write_json(&home.join(SETTINGS_FILE), self)
    }

    /// The largest file accepted, in bytes.
    pub fn limit_bytes(&self) -> u64 {
        u64::from(self.limit_gb) * 1_000_000_000
    }
}

/// The finished transfers an earlier run saved in `home`, oldest first. A file
/// that is missing, too large or damaged gives none.
pub fn load_history(home: &Path) -> Vec<TransferInfo> {
    let path = home.join(HISTORY_FILE);
    let size = std::fs::metadata(&path).map_or(0, |m| m.len());
    if size > MAX_HISTORY_BYTES {
        warn!("ignoring {HISTORY_FILE}: {size} bytes");
        return Vec::new();
    }
    let read: Option<Vec<TransferInfo>> = read_json(&path).unwrap_or_else(|e| {
        warn!("ignoring {HISTORY_FILE}: {e}");
        None
    });
    let mut list = read.unwrap_or_default();
    // The next transfers count on from the highest number: one near the end of
    // the range is not from here.
    list.retain(|t| t.state.is_finished() && t.id < u32::MAX / 2);
    list.drain(..list.len().saturating_sub(MAX_FINISHED));
    list
}

/// What `file send` prints for a file it queued.
pub fn queued_line(id: u32, peer: &str) -> String {
    format!("file {id}: queued for {peer}")
}

/// The transfer number in a text made by [`queued_line`].
pub fn queued_id(text: &str) -> Option<u32> {
    let (id, _) = text.strip_prefix("file ")?.split_once(": queued for ")?;
    id.parse().ok()
}

/// Which way a transfer goes, seen from this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Outgoing,
    Incoming,
}

/// Why a transfer did not complete, as both ends show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    /// The sender lacks the `files` permission on the receiver, or it was
    /// withdrawn while the file ran.
    NotAllowed,
    TooLarge,
    DiskFull,
    Busy,
    NoFolder,
    NameTaken,
    Invalid,
    Stalled,
    WrongSize,
    WriteFailed,
    /// The sender's file changed size or could not be read.
    ReadFailed,
    /// The peer's version cannot receive files.
    OlderVersion,
    NotConnected,
    /// The session ended while it ran.
    Disconnected,
    Unpaired,
    /// This device's service stopped.
    Shutdown,
    Failed,
}

impl From<FileRefusal> for Problem {
    fn from(r: FileRefusal) -> Problem {
        match r {
            FileRefusal::NotAllowed => Problem::NotAllowed,
            FileRefusal::TooLarge => Problem::TooLarge,
            FileRefusal::DiskFull => Problem::DiskFull,
            FileRefusal::Busy => Problem::Busy,
            FileRefusal::NoFolder => Problem::NoFolder,
            FileRefusal::NameTaken => Problem::NameTaken,
            FileRefusal::Invalid => Problem::Invalid,
            FileRefusal::Failed => Problem::Failed,
        }
    }
}

impl From<FileFailure> for Problem {
    fn from(f: FileFailure) -> Problem {
        match f {
            // Reported as a cancel, never through here.
            FileFailure::Cancelled | FileFailure::Failed => Problem::Failed,
            FileFailure::NotAllowed => Problem::NotAllowed,
            FileFailure::Stalled => Problem::Stalled,
            FileFailure::WrongSize => Problem::WrongSize,
            FileFailure::WriteFailed => Problem::WriteFailed,
        }
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Problem::NotAllowed => "not allowed",
            Problem::TooLarge => "larger than the receiver takes",
            Problem::DiskFull => "the receiver's disk would get too full",
            Problem::Busy => "the receiver is busy",
            Problem::NoFolder => "the receiver has no receiving folder",
            Problem::NameTaken => "every form of the name is taken",
            Problem::Invalid => "invalid offer",
            Problem::Stalled => "stalled",
            Problem::WrongSize => "wrong size",
            Problem::WriteFailed => "the receiver could not write it",
            Problem::ReadFailed => "the file changed or could not be read",
            Problem::OlderVersion => "the device's version cannot receive files",
            Problem::NotConnected => "not connected",
            Problem::Disconnected => "the connection ended",
            Problem::Unpaired => "unpaired",
            Problem::Shutdown => "the service stopped",
            Problem::Failed => "failed",
        })
    }
}

/// Where a transfer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    /// Outgoing, behind another file to the same peer.
    Waiting,
    Running,
    /// Incoming, complete in the receiving folder.
    Saved,
    /// Outgoing, the receiver saved it.
    Sent,
    Refused(Problem),
    Failed(Problem),
    /// `by_peer`: the other end cancelled it.
    Cancelled {
        by_peer: bool,
    },
}

impl TransferState {
    pub fn is_finished(self) -> bool {
        !matches!(self, TransferState::Waiting | TransferState::Running)
    }
}

/// One transfer for clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferInfo {
    /// Counted from 1, and on from the saved history after a restart; `file
    /// cancel` takes it.
    pub id: u32,
    pub peer: DeviceId,
    pub direction: Direction,
    /// The file's name for display: the local name when sending, the
    /// peer's sanitized when receiving.
    pub name: String,
    pub size: u64,
    /// Bytes sent or received so far.
    pub done: u64,
    pub state: TransferState,
    /// When it came into this state, in Unix milliseconds: for a running one
    /// its start. 0 from a service that predates it.
    #[serde(default)]
    pub at_ms: u64,
    /// Incoming: the file in the receiving folder, the name it is saved
    /// under (reserved while it runs).
    #[serde(default)]
    pub file: Option<PathBuf>,
    /// This device's own text of what went wrong, such as an OS error.
    /// Never sent to the peer.
    #[serde(default)]
    pub detail: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaf_names_are_never_paths() {
        for (name, leaf) in [
            ("report.pdf", "report.pdf"),
            ("../../x", "_.._x"),
            ("..\\..\\x", "_.._x"),
            ("/etc/passwd", "_etc_passwd"),
            ("C:\\x", "C__x"),
            ("\\\\server\\share", "__server_share"),
            ("a:stream", "a_stream"),
            ("CON", "_CON"),
            ("con.txt", "_con.txt"),
            ("Con .txt", "_Con .txt"),
            ("COM¹", "_COM¹"),
            ("lpt9.log", "_lpt9.log"),
            ("COM10", "COM10"),
            ("console.txt", "console.txt"),
            ("NUL", "_NUL"),
            ("conin$", "_conin$"),
            ("CONOUT$.log", "_CONOUT$.log"),
            ("CONIN$x", "CONIN$x"),
            (".bashrc", "bashrc"),
            (". .", "file"),
            ("...", "file"),
            ("", "file"),
            ("name. . ", "name"),
            ("report\u{202e}fdp.exe", "reportfdp.exe"),
            ("a\u{200b}b\u{2066}c\u{feff}d\u{061c}e", "abcde"),
            ("a\0b", "ab"),
            ("tab\there\r\n", "tabhere"),
            ("\u{85}\u{9b}x\u{7f}", "x"),
            ("x<y>z|?*\"", "x_y_z____"),
            ("日本語のファイル.txt", "日本語のファイル.txt"),
            ("🦀 crab.rs", "🦀 crab.rs"),
            ("link.url", "link.url.txt"),
            ("Report.LNK", "Report.LNK.txt"),
            ("x.scf", "x.scf.txt"),
            ("Docs.library-ms", "Docs.library-ms.txt"),
            ("a.searchConnector-ms", "a.searchConnector-ms.txt"),
            ("desktop.ini", "desktop.ini.txt"),
            ("Desktop.INI. ", "Desktop.INI.txt"),
            ("autorun.inf", "autorun.inf.txt"),
            ("my desktop.ini", "my desktop.ini"),
            ("url", "url"),
            ("a.url\u{200b}", "a.url.txt"),
            ("a\u{ad}b\u{34f}c\u{3164}d\u{e0041}e\u{2028}f", "abcdef"),
        ] {
            assert_eq!(leaf_name(name), leaf, "{name:?}");
        }
    }

    #[test]
    fn long_names_are_cut_on_a_character_and_keep_a_short_extension() {
        let long = format!("{}.pdf", "a".repeat(1000));
        let leaf = leaf_name(&long);
        assert_eq!(leaf.len(), MAX_LEAF);
        assert!(leaf.ends_with("aaa.pdf"));
        // Three bytes each: the cut lands on a boundary below the cap.
        let wide = format!("{}.txt", "語".repeat(400));
        let leaf = leaf_name(&wide);
        assert!(leaf.len() <= MAX_LEAF && leaf.ends_with("語.txt"), "{leaf}");
        let emoji = "🦀".repeat(100);
        let leaf = leaf_name(&emoji);
        assert_eq!(leaf, "🦀".repeat(50));
        // A long extension is cut with the rest.
        let odd = format!("x.{}", "e".repeat(300));
        assert_eq!(leaf_name(&odd).len(), MAX_LEAF);
        // A neutralised name stays within the cap and keeps `.txt`.
        let shortcut = leaf_name(&format!("{}.url", "s".repeat(300)));
        assert_eq!(shortcut.len(), MAX_LEAF);
        assert!(shortcut.ends_with(".txt"), "{shortcut}");
        // A cut that ends on a dot does not leave it.
        let dots = format!("{}.{}", "a".repeat(199), "b".repeat(20));
        assert_eq!(leaf_name(&dots), "a".repeat(199));
    }

    /// A cut can end a name in an extension Explorer reads, or leave a device
    /// name as its stem: the rules apply to the cut name, within the cap.
    #[test]
    fn the_rules_hold_after_the_cut() {
        for ext in ["url", "lnk", "scf", "library-ms"] {
            for xs in [196, 195, 190] {
                let name = format!("{}.{ext}.{}", "x".repeat(xs), "y".repeat(20));
                let leaf = leaf_name(&name);
                assert!(leaf.len() <= MAX_LEAF, "{name}");
                assert!(!explorer_reads(&leaf), "{name} -> {leaf}");
                // Otherwise the cut keeps part of the extensions: nothing to fix.
                if xs >= 195 && ext.len() == 3 {
                    assert!(leaf.ends_with(".txt"), "{name} -> {leaf}");
                }
            }
        }
        // No dot in the first 200 bytes: the cut leaves `NUL` as the stem.
        let padded = format!("NUL{}z", " ".repeat(300));
        assert_eq!(leaf_name(&padded), "_NUL");
        let stem = format!("CON{}.{}", " ".repeat(250), "e".repeat(40));
        let leaf = leaf_name(&stem);
        assert!(leaf.starts_with("_CON") && !is_reserved(&leaf), "{leaf:?}");
        // A device name and an Explorer extension together.
        let both = format!("AUX{}.lnk.{}", " ".repeat(193), "q".repeat(30));
        let leaf = leaf_name(&both);
        assert!(!is_reserved(&leaf) && !explorer_reads(&leaf), "{leaf:?}");
        assert!(leaf.len() <= MAX_LEAF);
    }

    #[test]
    fn numbers_go_before_the_extension() {
        assert_eq!(numbered("report.pdf", 0), "report.pdf");
        assert_eq!(numbered("report.pdf", 1), "report (1).pdf");
        assert_eq!(numbered("archive.tar.gz", 2), "archive.tar (2).gz");
        assert_eq!(numbered("README", 999), "README (999)");
    }

    #[test]
    fn a_queued_line_gives_its_number_back() {
        assert_eq!(queued_id(&queued_line(41, "Mac: queued for 7")), Some(41));
        for other in ["cleared 3 finished transfers", "file 7: sent", ""] {
            assert_eq!(queued_id(other), None, "{other}");
        }
    }

    #[test]
    fn settings_fall_back_to_the_defaults() {
        let home = crate::temp_dir("files-settings");
        assert_eq!(FileSettings::load(&home).unwrap(), FileSettings::default());
        std::fs::write(
            home.join(SETTINGS_FILE),
            r#"{"folder":"relative/dir","limit_gb":5}"#,
        )
        .unwrap();
        assert_eq!(FileSettings::load(&home).unwrap(), FileSettings::default());
        let saved = FileSettings {
            folder: Some(home.clone()),
            limit_gb: 64,
        };
        saved.save(&home).unwrap();
        let loaded = FileSettings::load(&home).unwrap();
        assert_eq!(loaded, saved);
        assert_eq!(loaded.limit_bytes(), 64_000_000_000);
        std::fs::remove_dir_all(home).unwrap();
    }
}
