//! Wire protocol: ALPN strings, close codes, messages and framing.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::audio::{AudioConfig, AudioSource};
use crate::context::{ContextId, ItemReport};
use crate::platform::PlatformInfo;
use crate::video::{CodecCaps, DisplayTarget, SourceStats, StreamConfig};
use crate::{DeviceId, Error, Result};

pub const ALPN_SESSION: &[u8] = b"wsf/1";
pub const ALPN_PAIR: &[u8] = b"wsf-pair/1";
pub const ALPN_MEDIA: &[u8] = b"wsf-media/1";
pub const PROTOCOL_MINOR: u16 = 6;
/// The minor version that added audio streams (`StreamOpen::Audio`).
pub const AUDIO_MINOR: u16 = 1;
/// The minor version that added workstation contexts (`StreamOpen::Context`).
/// 2, not 1: development builds that had audio but not contexts said 1, and a
/// peer closes the session on a variant it does not know.
pub const CONTEXT_MINOR: u16 = 2;
/// The minor version that added file transfer (`StreamOpen::File`).
pub const FILES_MINOR: u16 = 3;
/// The minor version that added formatted text, images and files on the shared
/// clipboard (`StreamOpen::Clip`).
pub const CLIPS_MINOR: u16 = 4;
/// The minor version that added staying awake together and waking a display
/// (`Control::Awake`).
pub const AWAKE_MINOR: u16 = 5;
/// The minor version that added cameras (`DisplayTarget::Camera`).
pub const CAMERA_MINOR: u16 = 6;
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Largest accepted frame payload.
pub const MAX_FRAME: usize = 64 * 1024;
/// Longest device name kept from the network.
pub const MAX_NAME_CHARS: usize = 64;

/// Application close codes (`PROTOCOL.md`, "Close codes").
pub mod close {
    use quinn::VarInt;

    pub const DONE: VarInt = VarInt::from_u32(0x00);
    pub const PROTOCOL_ERROR: VarInt = VarInt::from_u32(0x01);
    pub const UNAUTHORIZED: VarInt = VarInt::from_u32(0x10);
    pub const WRONG_PEER: VarInt = VarInt::from_u32(0x11);
    pub const DUPLICATE: VarInt = VarInt::from_u32(0x12);
    pub const REVOKED: VarInt = VarInt::from_u32(0x13);
    pub const SHUTDOWN: VarInt = VarInt::from_u32(0x14);
    pub const PAIRING_CLOSED: VarInt = VarInt::from_u32(0x20);
    pub const PAIRING_REJECTED: VarInt = VarInt::from_u32(0x21);
    pub const PAIRING_FAILED: VarInt = VarInt::from_u32(0x22);
    pub const NO_SUCH_STREAM: VarInt = VarInt::from_u32(0x30);

    pub fn name(code: VarInt) -> &'static str {
        match code {
            DONE => "DONE",
            PROTOCOL_ERROR => "PROTOCOL_ERROR",
            UNAUTHORIZED => "UNAUTHORIZED",
            WRONG_PEER => "WRONG_PEER",
            DUPLICATE => "DUPLICATE",
            REVOKED => "REVOKED",
            SHUTDOWN => "SHUTDOWN",
            PAIRING_CLOSED => "PAIRING_CLOSED",
            PAIRING_REJECTED => "PAIRING_REJECTED",
            PAIRING_FAILED => "PAIRING_FAILED",
            NO_SUCH_STREAM => "NO_SUCH_STREAM",
            _ => "UNKNOWN",
        }
    }
}

/// QUIC transport error for the TLS `no_application_protocol` alert (120):
/// the peer does not speak our protocol major version.
pub fn no_application_protocol() -> quinn::TransportErrorCode {
    quinn::TransportErrorCode::crypto(120)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol_minor: u16,
    pub app_version: String,
    pub device_name: String,
    pub platform: PlatformInfo,
}

impl Hello {
    pub(crate) fn sanitized(self) -> Hello {
        Hello {
            app_version: sanitize(&self.app_version),
            device_name: sanitize(&self.device_name),
            platform: self.platform.sanitized(),
            ..self
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Control {
    Ping {
        nonce: u64,
    },
    Pong {
        nonce: u64,
    },
    Goodbye {
        reason: GoodbyeReason,
    },
    /// The sender's screens, after `Hello` and whenever they change.
    Screens {
        screens: Vec<ScreenInfo>,
    },
    /// Whether the sender shares its clipboard with the receiver. Sent only
    /// to a peer the sender's user allowed at some point: an older build
    /// closes the session on it.
    Clipboard {
        share: bool,
    },
    /// Minor version 5: sent only to a peer for which [`awake_supported`]
    /// holds. The sender's user is at work: stay awake for the next 60 s.
    /// `wake`: also turn the display on now, because that user asked for it.
    Awake {
        wake: bool,
    },
}

/// Largest clipboard text sent or accepted, in UTF-8 bytes.
pub const MAX_CLIPBOARD: usize = 1024 * 1024;

/// Most screens accepted from a peer.
pub const MAX_SCREENS: usize = 16;
/// Bound on screen coordinates and sizes accepted from a peer.
const MAX_COORD: i32 = 1_000_000;

/// One screen in the sender's pointer units (Windows and X11: physical
/// virtual-screen pixels; macOS: points; Wayland: logical pixels).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenInfo {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Pointer units per logical pixel x1000: Windows DPI scale (1500 = 150 %);
    /// 1000 on macOS (points), X11 (pixels, desktop scaling not read) and
    /// Wayland (logical pixels).
    pub scale_milli: u32,
    pub primary: bool,
}

impl ScreenInfo {
    /// Non-zero size, coordinates and sizes within ±1 000 000, scale between
    /// 10 % and 1000 %.
    pub fn is_valid(&self) -> bool {
        let bound = MAX_COORD.unsigned_abs();
        self.x.unsigned_abs() <= bound
            && self.y.unsigned_abs() <= bound
            && (1..=bound).contains(&self.width)
            && (1..=bound).contains(&self.height)
            && (100..=10_000).contains(&self.scale_milli)
    }

    pub fn right(&self) -> i32 {
        self.x + self.width as i32
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.height as i32
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        (self.x..self.right()).contains(&x) && (self.y..self.bottom()).contains(&y)
    }

    /// Whether both have the same position and size.
    pub fn same_place(&self, other: &ScreenInfo) -> bool {
        (self.x, self.y, self.width, self.height) == (other.x, other.y, other.width, other.height)
    }
}

/// Keeps the first [`MAX_SCREENS`] valid screens of a list from the network.
pub fn valid_screens(screens: Vec<ScreenInfo>) -> Vec<ScreenInfo> {
    screens
        .into_iter()
        .filter(ScreenInfo::is_valid)
        .take(MAX_SCREENS)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// First frame of every bidirectional stream after the control stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamOpen {
    /// The same bytes as [`InputFrame::Open`].
    Input {
        episode: u32,
    },
    Display(DisplayRequest),
    /// The sender's clipboard text follows as raw UTF-8 bytes until the end
    /// of the stream, at most [`MAX_CLIPBOARD`].
    Clipboard,
    /// Minor version 1: sent only to a peer for which [`audio_supported`]
    /// holds.
    Audio(AudioRequest),
    /// Minor version 2: sent only to a peer for which [`contexts_supported`]
    /// holds.
    Context(ContextRequest),
    /// Minor version 3: sent only to a peer for which [`files_supported`]
    /// holds. Exactly `size` bytes of the file follow once the receiver
    /// answered [`FileReply::Accepted`].
    File(FileOffer),
    /// Minor version 4: sent only to a peer for which [`clips_supported`]
    /// holds. The bytes of all parts follow in order once the receiver
    /// answered [`ClipReply::Accepted`].
    Clip(ClipOffer),
}

/// Whether a peer that announced `peer_minor` in its `Hello` understands
/// `StreamOpen::Audio`. An older peer closes the whole session on a variant it
/// does not know.
pub fn audio_supported(peer_minor: u16) -> bool {
    peer_minor.min(PROTOCOL_MINOR) >= AUDIO_MINOR
}

/// Whether a peer that announced `peer_minor` in its `Hello` understands
/// `StreamOpen::Context`.
pub fn contexts_supported(peer_minor: u16) -> bool {
    peer_minor.min(PROTOCOL_MINOR) >= CONTEXT_MINOR
}

/// Whether a peer that announced `peer_minor` in its `Hello` understands
/// `StreamOpen::File`.
pub fn files_supported(peer_minor: u16) -> bool {
    peer_minor.min(PROTOCOL_MINOR) >= FILES_MINOR
}

/// Whether a peer that announced `peer_minor` in its `Hello` understands
/// `StreamOpen::Clip`.
pub fn clips_supported(peer_minor: u16) -> bool {
    peer_minor.min(PROTOCOL_MINOR) >= CLIPS_MINOR
}

/// Whether a peer that announced `peer_minor` in its `Hello` understands
/// [`Control::Awake`].
pub fn awake_supported(peer_minor: u16) -> bool {
    peer_minor.min(PROTOCOL_MINOR) >= AWAKE_MINOR
}

/// Whether a peer that announced `peer_minor` in its `Hello` understands
/// [`DisplayTarget::Camera`]. One that does not closes the session on it.
pub fn camera_supported(peer_minor: u16) -> bool {
    peer_minor.min(PROTOCOL_MINOR) >= CAMERA_MINOR
}

/// Longest file name accepted in an offer, in UTF-8 bytes. A longer one is
/// refused as [`FileRefusal::Invalid`].
pub const MAX_FILE_NAME: usize = 1024;

/// Sender to receiver: one file. `name` is the sender's leaf name, untrusted:
/// the receiver makes its own from it (`files::leaf_name`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOffer {
    pub name: String,
    pub size: u64,
}

/// Receiver to sender, the first frame on a file stream. Never carries the
/// saved name, a path or an error text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileReply {
    Accepted,
    Rejected(FileRefusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileRefusal {
    /// The sender lacks the `files` permission.
    NotAllowed,
    /// Larger than the largest file the receiver takes.
    TooLarge,
    /// It would leave less free space than the receiver keeps.
    DiskFull,
    /// A file from this sender is running already, or too many in all.
    Busy,
    /// The receiver has no receiving folder.
    NoFolder,
    /// The name and its numbered forms up to 999 are all taken.
    NameTaken,
    /// The offer's name is too long.
    Invalid,
    Failed,
}

/// Receiver to sender, the last frame on a file stream; the receiver then
/// finishes its side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileDone {
    Saved,
    Failed(FileFailure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileFailure {
    /// The receiver's user cancelled it.
    Cancelled,
    /// The permission was withdrawn while it ran.
    NotAllowed,
    /// No byte arrived for the stall time.
    Stalled,
    /// More or fewer bytes than offered.
    WrongSize,
    /// The receiver could not write or keep it.
    WriteFailed,
    Failed,
}

/// Application codes of `reset` and `stop_sending` on a file stream and on a
/// clip stream.
pub mod file_code {
    use quinn::VarInt;

    /// The user at the end that used it cancelled the transfer.
    pub const CANCELLED: VarInt = VarInt::from_u32(0x01);
    /// The end that used it stopped for another reason: the sender's file
    /// changed size or could not be read; the receiver failed or refused.
    pub const FAILED: VarInt = VarInt::from_u32(0x02);
    /// A clip: the sender has a newer one. A file: the receiver has another
    /// session with the sender, which sends it again there.
    pub const REPLACED: VarInt = VarInt::from_u32(0x03);
}

/// Sender to receiver: one copy on the clipboard. `clip::check_offer` says
/// which parts go together. At most 100 names of 200 bytes, so it always fits
/// [`MAX_FRAME`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipOffer {
    pub parts: Vec<ClipPart>,
}

/// Without the names of copied files.
impl std::fmt::Debug for ClipOffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ClipOffer({} parts)", self.parts.len())
    }
}

/// `size` bytes of the clip. No `Debug`: it may hold a file name.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipPart {
    /// UTF-8 with LF line ends.
    Text {
        size: u64,
    },
    /// UTF-8: the fragment that was copied, or a whole page.
    Html {
        size: u64,
    },
    Rtf {
        size: u64,
    },
    Png {
        size: u64,
    },
    /// `name` is untrusted, although the sender makes it a leaf name: the
    /// receiver makes its own from it.
    File {
        name: String,
        size: u64,
    },
}

impl ClipPart {
    pub fn size(&self) -> u64 {
        match self {
            ClipPart::Text { size }
            | ClipPart::Html { size }
            | ClipPart::Rtf { size }
            | ClipPart::Png { size }
            | ClipPart::File { size, .. } => *size,
        }
    }
}

/// Receiver to sender, the first frame on a clip stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipReply {
    Accepted,
    Rejected(ClipRefusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipRefusal {
    /// The receiver does not share its clipboard with the sender now.
    NotAllowed,
    /// The clip has files, and the sender lacks the `files` permission.
    FilesNotAllowed,
    TooLarge,
    /// The files would leave less free space than the receiver keeps.
    DiskFull,
    /// The parts do not go together, or a name is not one.
    Invalid,
    Failed,
}

/// Receiver to sender, the last frame on a clip stream; the receiver then
/// finishes its side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipDone {
    /// It is on the receiver's clipboard.
    Pasted,
    /// It arrived, but something newer is on the receiver's clipboard.
    Kept,
    Failed(ClipFailure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipFailure {
    /// The receiver's user cancelled it.
    Cancelled,
    /// A permission was withdrawn while it ran.
    NotAllowed,
    /// A newer clip of the sender came while it ran.
    Replaced,
    Stalled,
    /// More or fewer bytes than offered.
    WrongSize,
    /// Text that is not UTF-8, or an image that does not decode.
    Invalid,
    /// The receiver could not keep it or put it on its clipboard.
    WriteFailed,
    Failed,
}

/// Requester to receiver; the receiver answers with one [`ContextReply`].
/// Never carries a setup: each device saves and applies only its own part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextRequest {
    pub id: ContextId,
    pub name: String,
    pub op: ContextOp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextOp {
    /// Save the receiver's current setup as its part. `devices`: every
    /// device of the context, the requester included.
    Save {
        devices: Vec<DeviceId>,
    },
    Switch,
    Rename,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextReply {
    /// What the receiver did, one entry per item.
    Done {
        items: Vec<ItemReport>,
    },
    Rejected {
        reason: ContextReject,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextReject {
    /// The requester lacks the `contexts` permission.
    NotAllowed,
    /// No such context here, or it does not name the requester.
    Unknown,
    TooMany,
    Failed,
}

/// Listener to source. The listener ends the stream by finishing or
/// resetting its side; it sends nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioRequest {
    /// Chosen by the listener, different for every request, and never the
    /// number of a display stream it waits for. Names the media connection.
    pub stream: u32,
    pub source: AudioSource,
}

/// Source to listener on the request stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioReply {
    Accepted {
        config: AudioConfig,
    },
    Rejected {
        reason: AudioReject,
    },
    /// The last frame.
    Ended {
        reason: AudioEnd,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioReject {
    /// The peer lacks the permission for that source.
    NotAllowed,
    /// This device cannot capture that source.
    Unsupported,
    TooMany,
    Failed,
    /// The echo guard (D53): this device plays the microphone of the peer
    /// that asks for its microphone.
    Loop,
}

/// Why the source ended an audio stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioEnd {
    /// The listener ended it.
    Stopped,
    PermissionWithdrawn,
    Unpaired,
    Shutdown,
    Failed,
}

impl std::fmt::Display for AudioReject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            AudioReject::NotAllowed => "not allowed",
            AudioReject::Unsupported => "unsupported",
            AudioReject::TooMany => "too many streams",
            AudioReject::Failed => "failed",
            AudioReject::Loop => "it would make a loop",
        })
    }
}

impl std::fmt::Display for AudioEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            AudioEnd::Stopped => "stopped by the listener",
            AudioEnd::PermissionWithdrawn => "permission withdrawn",
            AudioEnd::Unpaired => "unpaired",
            AudioEnd::Shutdown => "shutdown",
            AudioEnd::Failed => "failed",
        })
    }
}

/// Viewer to source. The viewer ends the stream by finishing or resetting
/// its side; it sends nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayRequest {
    /// Chosen by the viewer, different for every request. Names the media
    /// connection.
    pub stream: u32,
    /// The viewer's number for what it shows on one of its monitors. The
    /// same number gets the same virtual display again.
    pub slot: u32,
    pub target: DisplayTarget,
    pub decoders: Vec<CodecCaps>,
}

/// Source to viewer on the request stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayReply {
    /// `screen` is the streamed screen in the source's pointer units. For a
    /// camera it holds only the size and is not used.
    Accepted {
        config: StreamConfig,
        screen: ScreenInfo,
    },
    Rejected {
        reason: DisplayReject,
    },
    /// The streamed screen is elsewhere now.
    Screen(ScreenInfo),
    /// Once a second.
    Stats(SourceStats),
    /// The last frame.
    Ended {
        reason: DisplayEnd,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayReject {
    /// The peer lacks the permission to view, to extend or to use the camera.
    NotAllowed,
    /// This device cannot stream that, or not in that mode.
    Unsupported,
    NoSuchScreen,
    NoCommonCodec,
    /// For a camera: it streams already.
    TooMany,
    Failed,
    /// Minor version 6, like the next two: this device has no camera now.
    NoCamera,
    /// Another program uses the camera.
    CameraBusy,
    /// The privacy settings block the camera, or its user was just asked.
    CameraBlocked,
}

/// Why the source ended a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayEnd {
    /// The viewer ended it.
    Stopped,
    PermissionWithdrawn,
    Unpaired,
    Shutdown,
    Failed,
}

impl std::fmt::Display for DisplayReject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DisplayReject::NotAllowed => "not allowed",
            DisplayReject::Unsupported => "unsupported",
            DisplayReject::NoSuchScreen => "no such screen",
            DisplayReject::NoCommonCodec => "no common codec",
            DisplayReject::TooMany => "too many streams",
            DisplayReject::Failed => "failed",
            DisplayReject::NoCamera => "no camera",
            DisplayReject::CameraBusy => "camera in use",
            DisplayReject::CameraBlocked => "camera blocked",
        })
    }
}

impl std::fmt::Display for DisplayEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DisplayEnd::Stopped => "stopped by the viewer",
            DisplayEnd::PermissionWithdrawn => "permission withdrawn",
            DisplayEnd::Unpaired => "unpaired",
            DisplayEnd::Shutdown => "shutdown",
            DisplayEnd::Failed => "failed",
        })
    }
}

/// First frame on a media connection, from the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaOpen {
    pub stream: u32,
}

/// Controller to receiver on the input stream. The first frame is `Open`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputFrame {
    /// Requests control. `episode` also tags this episode's pointer datagrams.
    Open {
        episode: u32,
    },
    /// USB HID keyboard page (0x07) usage, or a Mac function
    /// ([`keymap::MISSION_CONTROL`](crate::keymap::MISSION_CONTROL) and the
    /// others).
    Key {
        usage: u16,
        down: bool,
    },
    /// The receiver moves the pointer to `x`, `y` first.
    Button {
        button: Button,
        down: bool,
        x: i32,
        y: i32,
    },
    /// 1/120 notch units, positive is right and up. The receiver moves the
    /// pointer to `x`, `y` first.
    Scroll {
        dx: i32,
        dy: i32,
        x: i32,
        y: i32,
    },
    Keepalive,
    Stop,
}

/// Receiver to controller on the input stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputReply {
    Accepted,
    Rejected {
        reason: RejectReason,
    },
    /// The receiver ended control.
    Revoked {
        reason: RevokeReason,
    },
    Keepalive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RejectReason {
    /// The peer does not have permission to control this device.
    NotAllowed,
    /// Another controller, or this device controls someone itself.
    Busy,
    /// This device cannot inject input.
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RevokeReason {
    /// The local user released control.
    Released,
    PermissionWithdrawn,
    Unpaired,
    Shutdown,
    /// The local emergency hotkey.
    Hotkey,
}

impl std::fmt::Display for RejectReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            RejectReason::NotAllowed => "not allowed",
            RejectReason::Busy => "busy",
            RejectReason::Unsupported => "unsupported",
        })
    }
}

impl std::fmt::Display for RevokeReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            RevokeReason::Released => "released",
            RevokeReason::PermissionWithdrawn => "permission withdrawn",
            RevokeReason::Unpaired => "unpaired",
            RevokeReason::Shutdown => "shutdown",
            RevokeReason::Hotkey => "emergency hotkey",
        })
    }
}

/// QUIC datagrams, `postcard` encoded; the variant index is the 1-byte tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Datagram {
    /// Absolute pointer position in receiver pointer units.
    Pointer {
        episode: u32,
        seq: u32,
        x: i32,
        y: i32,
    },
}

/// Whether `seq` is newer than `last` in wrapping order.
pub fn seq_newer(seq: u32, last: Option<u32>) -> bool {
    last.is_none_or(|last| (seq.wrapping_sub(last) as i32) > 0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GoodbyeReason {
    Shutdown,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairHello {
    pub protocol_minor: u16,
    pub device_name: String,
    pub platform: PlatformInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairCommit {
    pub device_name: String,
    pub platform: PlatformInfo,
    pub commitment: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairNonce {
    pub ni: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairReveal {
    pub nr: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairDecision {
    pub accept: bool,
}

/// Encodes one frame: 4-byte big-endian length, then the `postcard` payload.
pub fn encode_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>> {
    let payload = postcard::to_stdvec(msg).map_err(|e| Error::Protocol(e.to_string()))?;
    if payload.len() > MAX_FRAME {
        return Err(Error::Protocol("frame too large".into()));
    }
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Reads one frame. The length is checked against [`MAX_FRAME`] before the
/// payload buffer is allocated. Oversized, truncated and undecodable frames
/// are [`Error::Protocol`].
pub async fn read_frame<T: DeserializeOwned, R: AsyncRead + Unpin>(r: &mut R) -> Result<T> {
    let mut header = [0; 4];
    r.read_exact(&mut header).await.map_err(read_error)?;
    let len = u32::from_be_bytes(header) as usize;
    if len > MAX_FRAME {
        return Err(Error::Protocol(format!(
            "frame of {len} bytes is too large"
        )));
    }
    let mut payload = vec![0; len];
    r.read_exact(&mut payload).await.map_err(read_error)?;
    postcard::from_bytes(&payload).map_err(|e| Error::Protocol(format!("undecodable frame: {e}")))
}

pub async fn write_frame<T: Serialize>(s: &mut quinn::SendStream, msg: &T) -> Result<()> {
    s.write_all(&encode_frame(msg)?).await?;
    Ok(())
}

fn read_error(e: std::io::Error) -> Error {
    if e.kind() == std::io::ErrorKind::UnexpectedEof {
        return Error::Protocol("truncated frame".into());
    }
    match e
        .into_inner()
        .map(|inner| inner.downcast::<quinn::ReadError>())
    {
        Some(Ok(read)) => (*read).into(),
        Some(Err(other)) => Error::Io(std::io::Error::other(other)),
        None => Error::Protocol("read failed".into()),
    }
}

/// Makes a name received from the network safe to display: removes control
/// characters (which neutralizes ANSI escapes, `\r` and `\n`) and bidi
/// controls, trims, caps at [`MAX_NAME_CHARS`] characters. Empty becomes
/// `unnamed`.
pub fn sanitize(name: &str) -> String {
    let capped = clean(name, MAX_NAME_CHARS);
    if capped.is_empty() {
        "unnamed".to_string()
    } else {
        capped
    }
}

/// Characters that show as nothing, or as a blank, and can hide or pad text:
/// every `Default_Ignorable_Code_Point` of Unicode 16 (soft hyphen, joiners,
/// bidi controls, Hangul fillers, variation selectors, tags and the
/// unassigned ones of those ranges), and the line and paragraph separators and
/// interlinear annotations. Both [`clean`] and file names
/// (`files::leaf_name`) drop them.
pub fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFFB}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// [`sanitize`] with a cap of `max` characters, and empty stays empty.
pub fn clean(text: &str, max: usize) -> String {
    let cleaned: String = text
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !invisible(c)
                && !matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .collect();
    let capped: String = cleaned.trim().chars().take(max).collect();
    capped.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn platform() -> PlatformInfo {
        PlatformInfo::detect()
    }

    #[tokio::test]
    async fn frame_roundtrip() {
        let hello = Hello {
            protocol_minor: 0,
            app_version: "1.2.3".into(),
            device_name: "desk".into(),
            platform: platform(),
        };
        let mut bytes = encode_frame(&hello).unwrap();
        bytes.extend(encode_frame(&Control::Ping { nonce: 7 }).unwrap());
        let mut reader = bytes.as_slice();
        assert_eq!(read_frame::<Hello, _>(&mut reader).await.unwrap(), hello);
        assert_eq!(
            read_frame::<Control, _>(&mut reader).await.unwrap(),
            Control::Ping { nonce: 7 }
        );
    }

    #[tokio::test]
    async fn rejects_oversized_before_reading_payload() {
        let mut bytes = ((MAX_FRAME + 1) as u32).to_be_bytes().to_vec();
        bytes.extend([0; 16]);
        let err = read_frame::<Control, _>(&mut bytes.as_slice()).await;
        assert!(matches!(err, Err(Error::Protocol(m)) if m.contains("too large")));
        // A huge length must not allocate: u32::MAX is rejected the same way.
        let bytes = u32::MAX.to_be_bytes();
        assert!(matches!(
            read_frame::<Control, _>(&mut bytes.as_slice()).await,
            Err(Error::Protocol(_))
        ));
        assert!(encode_frame(&vec![0u8; MAX_FRAME + 1]).is_err());
    }

    #[tokio::test]
    async fn rejects_truncated_and_garbage() {
        let frame = encode_frame(&Control::Pong { nonce: 1 }).unwrap();
        for cut in [1, 3, frame.len() - 1] {
            let err = read_frame::<Control, _>(&mut &frame[..cut]).await;
            assert!(matches!(err, Err(Error::Protocol(m)) if m.contains("truncated")));
        }
        let mut garbage = 3u32.to_be_bytes().to_vec();
        garbage.extend([0xff, 0xff, 0xff]);
        let err = read_frame::<Control, _>(&mut garbage.as_slice()).await;
        assert!(matches!(err, Err(Error::Protocol(m)) if m.contains("undecodable")));
        // Unknown enum variant.
        let mut unknown = 1u32.to_be_bytes().to_vec();
        unknown.push(9);
        assert!(
            read_frame::<Control, _>(&mut unknown.as_slice())
                .await
                .is_err()
        );
    }

    fn screen(x: i32, width: u32) -> ScreenInfo {
        ScreenInfo {
            x,
            y: 0,
            width,
            height: 1080,
            scale_milli: 1000,
            primary: false,
        }
    }

    #[test]
    fn screen_validation_drops_invalid_and_caps() {
        let bad = [
            screen(0, 0),
            ScreenInfo {
                height: 0,
                ..screen(0, 10)
            },
            screen(1_000_001, 10),
            screen(-1_000_001, 10),
            screen(0, 1_000_001),
            ScreenInfo {
                scale_milli: 0,
                ..screen(0, 10)
            },
            ScreenInfo {
                y: i32::MIN,
                ..screen(0, 10)
            },
        ];
        assert!(bad.iter().all(|s| !s.is_valid()));
        assert!(screen(-1_000_000, 1_000_000).is_valid());
        let mut list = bad.to_vec();
        list.extend((0..20).map(|i| screen(i * 1920, 1920)));
        let kept = valid_screens(list);
        assert_eq!(kept.len(), MAX_SCREENS);
        assert_eq!(kept[0], screen(0, 1920));
    }

    #[test]
    fn pointer_datagram_has_one_byte_tag() {
        let d = Datagram::Pointer {
            episode: 1,
            seq: 2,
            x: -3,
            y: 4,
        };
        let bytes = postcard::to_stdvec(&d).unwrap();
        assert_eq!(bytes[0], 0);
        assert_eq!(postcard::from_bytes::<Datagram>(&bytes).unwrap(), d);
        assert!(postcard::from_bytes::<Datagram>(&[1, 0, 0, 0, 0]).is_err());
    }

    #[test]
    fn seq_ordering_wraps() {
        assert!(seq_newer(0, None));
        assert!(seq_newer(5, Some(4)));
        assert!(!seq_newer(4, Some(4)));
        assert!(!seq_newer(3, Some(4)));
        assert!(seq_newer(0, Some(u32::MAX)));
        assert!(seq_newer(10, Some(u32::MAX - 10)));
        assert!(!seq_newer(u32::MAX, Some(0)));
    }

    #[tokio::test]
    async fn input_frames_roundtrip() {
        let frames = [
            InputFrame::Open { episode: 9 },
            InputFrame::Key {
                usage: 0xe6,
                down: true,
            },
            InputFrame::Button {
                button: Button::Forward,
                down: false,
                x: -1920,
                y: 5,
            },
            InputFrame::Scroll {
                dx: -120,
                dy: 240,
                x: 0,
                y: 0,
            },
            InputFrame::Keepalive,
            InputFrame::Stop,
        ];
        let mut bytes = Vec::new();
        for f in &frames {
            bytes.extend(encode_frame(f).unwrap());
        }
        let mut reader = bytes.as_slice();
        for f in frames {
            assert_eq!(read_frame::<InputFrame, _>(&mut reader).await.unwrap(), f);
        }
    }

    #[tokio::test]
    async fn stream_opens_roundtrip_and_input_keeps_its_bytes() {
        use crate::video::{Chroma, Codec, DisplayMode};
        let input = encode_frame(&StreamOpen::Input { episode: 300 }).unwrap();
        assert_eq!(
            input,
            encode_frame(&InputFrame::Open { episode: 300 }).unwrap()
        );
        let mode = DisplayMode {
            width: 2560,
            height: 1440,
            refresh_mhz: 60_000,
            scale_milli: 2000,
        };
        let request = DisplayRequest {
            stream: 7,
            slot: 1,
            target: DisplayTarget::Virtual(mode),
            decoders: vec![CodecCaps {
                codec: Codec::Hevc,
                chroma: Chroma::Yuv420,
                max_width: 8192,
                max_height: 8192,
                hardware: true,
            }],
        };
        let open = StreamOpen::Display(request);
        let bytes = encode_frame(&open).unwrap();
        assert_eq!(
            read_frame::<StreamOpen, _>(&mut bytes.as_slice())
                .await
                .unwrap(),
            open
        );
        // Cameras came after screens.
        let camera = encode_frame(&DisplayTarget::Camera).unwrap();
        assert_eq!(camera[4..], [2]);
        // Audio came last: an older peer knows the first three by their tags.
        let audio = StreamOpen::Audio(AudioRequest {
            stream: 8,
            source: AudioSource::Microphone,
        });
        let bytes = encode_frame(&audio).unwrap();
        assert_eq!(bytes[4], 3);
        assert_eq!(
            read_frame::<StreamOpen, _>(&mut bytes.as_slice())
                .await
                .unwrap(),
            audio
        );
        // Contexts came after audio.
        let context = StreamOpen::Context(ContextRequest {
            id: ContextId([7; 16]),
            name: "Work".into(),
            op: ContextOp::Save {
                devices: vec![DeviceId([1; 32])],
            },
        });
        let bytes = encode_frame(&context).unwrap();
        assert_eq!(bytes[4], 4);
        assert_eq!(
            read_frame::<StreamOpen, _>(&mut bytes.as_slice())
                .await
                .unwrap(),
            context
        );
        // Files came after contexts.
        let file = StreamOpen::File(FileOffer {
            name: "notes.txt".into(),
            size: 12,
        });
        let bytes = encode_frame(&file).unwrap();
        assert_eq!(bytes[4], 5);
        assert_eq!(
            read_frame::<StreamOpen, _>(&mut bytes.as_slice())
                .await
                .unwrap(),
            file
        );
        // Clips came after files. The largest offer fits a frame.
        let name = "\u{1F980}".repeat(50);
        let part = ClipPart::File {
            name,
            size: u64::MAX,
        };
        let clip = StreamOpen::Clip(ClipOffer {
            parts: vec![part; crate::clip::MAX_CLIP_FILES],
        });
        let bytes = encode_frame(&clip).unwrap();
        assert_eq!(bytes[4], 6);
        assert_eq!(
            read_frame::<StreamOpen, _>(&mut bytes.as_slice())
                .await
                .unwrap(),
            clip
        );
        // No other input frame passes for a stream's first one.
        for frame in [
            InputFrame::Key {
                usage: 4,
                down: true,
            },
            InputFrame::Keepalive,
        ] {
            let bytes = encode_frame(&frame).unwrap();
            let read = read_frame::<StreamOpen, _>(&mut bytes.as_slice()).await;
            assert!(matches!(read, Err(Error::Protocol(_))), "{frame:?}");
        }
    }

    #[tokio::test]
    async fn display_replies_roundtrip() {
        use crate::video::{Chroma, Codec, DisplayMode};
        let config = StreamConfig {
            codec: Codec::H264,
            chroma: Chroma::Yuv420,
            mode: DisplayMode {
                width: 320,
                height: 200,
                refresh_mhz: 30_000,
                scale_milli: 1000,
            },
            max_bitrate_kbps: 5_000,
        };
        let replies = [
            DisplayReply::Accepted {
                config,
                screen: screen(-320, 320),
            },
            DisplayReply::Rejected {
                reason: DisplayReject::NoCommonCodec,
            },
            DisplayReply::Rejected {
                reason: DisplayReject::NoCamera,
            },
            DisplayReply::Rejected {
                reason: DisplayReject::CameraBlocked,
            },
            DisplayReply::Screen(screen(0, 320)),
            DisplayReply::Stats(SourceStats {
                frames: 9,
                ..SourceStats::default()
            }),
            DisplayReply::Ended {
                reason: DisplayEnd::PermissionWithdrawn,
            },
        ];
        let mut bytes = Vec::new();
        for reply in &replies {
            bytes.extend(encode_frame(reply).unwrap());
        }
        let mut reader = bytes.as_slice();
        for reply in replies {
            assert_eq!(
                read_frame::<DisplayReply, _>(&mut reader).await.unwrap(),
                reply
            );
        }
    }

    #[test]
    fn audio_is_asked_only_of_peers_that_know_it() {
        assert!(!audio_supported(0));
        assert!(audio_supported(1));
        assert!(audio_supported(7));
        assert!(!contexts_supported(0));
        // Development builds with audio but not contexts said minor 1.
        assert!(!contexts_supported(1));
        assert!(contexts_supported(2));
        assert!(!files_supported(2));
        assert!(files_supported(3));
        assert!(files_supported(9));
        assert!(!clips_supported(3));
        assert!(clips_supported(4));
        assert!(!awake_supported(4));
        assert!(awake_supported(5));
        assert!(!camera_supported(5));
        assert!(camera_supported(6));
    }

    #[test]
    fn sanitizes_untrusted_names() {
        assert_eq!(sanitize("  desk  "), "desk");
        assert_eq!(sanitize("\x1b[31mevil\r\nname\x07"), "[31mevilname");
        assert_eq!(sanitize("a\u{202E}b\u{2066}c\u{200F}d"), "abcd");
        assert_eq!(
            sanitize(
                "a\u{ad}b\u{34f}c\u{115f}\u{1160}d\u{180e}e\u{2028}\u{2029}f\u{3164}g\u{ffa0}h\u{fff9}\u{fffb}i\u{e0001}\u{e007f}j"
            ),
            "abcdefghij"
        );
        assert_eq!(sanitize("\u{3164}\u{3164}"), "unnamed");
        // Every Default_Ignorable_Code_Point range, at both ends.
        for c in [
            '\u{ad}',
            '\u{34f}',
            '\u{61c}',
            '\u{115f}',
            '\u{1160}',
            '\u{17b4}',
            '\u{17b5}',
            '\u{180b}',
            '\u{180f}',
            '\u{200b}',
            '\u{200f}',
            '\u{202a}',
            '\u{202e}',
            '\u{2060}',
            '\u{206f}',
            '\u{3164}',
            '\u{fe00}',
            '\u{fe0f}',
            '\u{feff}',
            '\u{ffa0}',
            '\u{fff0}',
            '\u{fff8}',
            '\u{1bca0}',
            '\u{1bca3}',
            '\u{1d173}',
            '\u{1d17a}',
            '\u{e0000}',
            '\u{e0100}',
            '\u{e0fff}',
        ] {
            assert!(invisible(c), "{:x}", c as u32);
            assert_eq!(sanitize(&format!("a{c}b")), "ab", "{:x}", c as u32);
            assert_eq!(crate::files::leaf_name(&format!("a{c}b")), "ab");
        }
        for c in ['a', '\u{17b3}', '\u{1bca4}', '\u{e1000}', '\u{fe10}'] {
            assert!(!invisible(c), "{:x}", c as u32);
        }
        assert_eq!(sanitize("\u{0085}\t\n"), "unnamed");
        assert_eq!(sanitize(""), "unnamed");
        let long = "é".repeat(100);
        assert_eq!(sanitize(&long).chars().count(), MAX_NAME_CHARS);
        assert_eq!(sanitize("日本語のPC"), "日本語のPC");
    }
}
