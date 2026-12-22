//! What a copy on the shared clipboard holds, its limits, the pictures in it
//! and what the clipboard history reports to clients (D75 to D77). The node's
//! part is in `node::clipboard` and `node::history`; see PROTOCOL.md,
//! "Clipboard".
//!
//! Rules: nothing here that holds content or a file name shows it in its
//! `Debug` output, and no error names any of it.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::files::MAX_LEAF;
use crate::protocol::{ClipFailure, ClipOffer, ClipPart, ClipRefusal, MAX_CLIPBOARD, invisible};
use crate::{DeviceId, Error, Result};

/// Largest HTML and largest RTF of a text, in bytes. A larger one is left out
/// and the rest goes.
pub const MAX_RICH: usize = 4 * 1024 * 1024;
/// Largest image, as PNG and in pixels.
pub const MAX_PNG: usize = 64 * 1024 * 1024;
pub const MAX_PIXELS: u64 = 64_000_000;
/// Most files of a copy, and their bytes together.
pub const MAX_CLIP_FILES: usize = 100;
pub const MAX_CLIP_BYTES: u64 = 200_000_000;
/// Longest start of a copied text shown in a list, in characters.
pub const MAX_PREVIEW: usize = 200;
/// File names of a copy shown in a list.
pub const MAX_NAMES: usize = 5;
/// The size a picture's thumbnail fits in.
pub const THUMBNAIL: (u32, u32) = (240, 150);

/// The content of a clipboard: files, or a text with its formatting, or an
/// image. An adapter fills in the first of these that is there. No `Debug`:
/// it would print what was copied.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Clip {
    /// Line ends are LF. An adapter may stop reading behind [`MAX_CLIPBOARD`]
    /// bytes: a longer text is not shared.
    pub text: Option<String>,
    /// The formatting of `text`; never without it. HTML alone comes with a
    /// copied image and only links to the picture.
    pub html: Option<String>,
    pub rtf: Option<Vec<u8>>,
    pub png: Option<Vec<u8>>,
    /// Full paths.
    pub files: Vec<PathBuf>,
    /// An image was there that is over the limits, so it was not read.
    pub image_too_large: bool,
}

impl Clip {
    pub fn text(text: impl Into<String>) -> Clip {
        Clip {
            text: Some(text.into()),
            ..Clip::default()
        }
    }

    pub fn kind(&self) -> ClipKind {
        if !self.files.is_empty() {
            ClipKind::Files
        } else if self.png.is_some() || self.image_too_large {
            ClipKind::Image
        } else if self.html.is_some() || self.rtf.is_some() {
            ClipKind::FormattedText
        } else {
            ClipKind::Text
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipKind {
    Text,
    FormattedText,
    Image,
    Files,
}

impl std::fmt::Display for ClipKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ClipKind::Text => "text",
            ClipKind::FormattedText => "formatted text",
            ClipKind::Image => "an image",
            ClipKind::Files => "files",
        })
    }
}

/// Why a copy did not get to the other clipboard, as the history shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipProblem {
    /// One of the two does not share the clipboard with the other any more.
    NotAllowed,
    /// The receiver does not let the sender send files.
    FilesNotAllowed,
    /// The peer's version takes only text.
    OlderVersion,
    TooLarge,
    /// More than [`MAX_CLIP_FILES`] files.
    TooMany,
    /// A folder is among the files.
    Folder,
    /// A file could not be read, or changed while it was sent.
    Unreadable,
    DiskFull,
    /// The content or the offer was not what it claimed to be.
    Invalid,
    Stalled,
    WrongSize,
    /// The receiver could not keep it or put it on its clipboard.
    WriteFailed,
    Disconnected,
    Shutdown,
    Failed,
}

impl From<ClipRefusal> for ClipProblem {
    fn from(why: ClipRefusal) -> ClipProblem {
        match why {
            ClipRefusal::NotAllowed => ClipProblem::NotAllowed,
            ClipRefusal::FilesNotAllowed => ClipProblem::FilesNotAllowed,
            ClipRefusal::TooLarge => ClipProblem::TooLarge,
            ClipRefusal::Invalid => ClipProblem::Invalid,
            ClipRefusal::DiskFull => ClipProblem::DiskFull,
            ClipRefusal::Failed => ClipProblem::Failed,
        }
    }
}

impl std::fmt::Display for ClipProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ClipProblem::NotAllowed => "not allowed",
            ClipProblem::FilesNotAllowed => "the receiver does not allow files",
            ClipProblem::OlderVersion => "the device's version shares only text",
            ClipProblem::TooLarge => "too large",
            ClipProblem::TooMany => "too many files",
            ClipProblem::Folder => "folders are not shared",
            ClipProblem::Unreadable => "a file changed or could not be read",
            ClipProblem::DiskFull => "the receiver's disk would get too full",
            ClipProblem::Invalid => "invalid content",
            ClipProblem::Stalled => "stalled",
            ClipProblem::WrongSize => "wrong size",
            ClipProblem::WriteFailed => "the receiver could not write it",
            ClipProblem::Disconnected => "the connection ended",
            ClipProblem::Shutdown => "the service stopped",
            ClipProblem::Failed => "failed",
        })
    }
}

/// Where a copy is on its way to or from one device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipState {
    Sending,
    Receiving,
    /// On the receiver's clipboard.
    Pasted,
    /// Arrived, but something newer was on the receiver's clipboard: it is in
    /// its history only.
    Kept,
    /// Sent as plain text to a device whose version does not answer.
    Sent,
    /// A newer copy took its place while it was on its way.
    Replaced,
    /// `by_peer`: the other end cancelled it.
    Cancelled {
        by_peer: bool,
    },
    Failed(ClipProblem),
}

impl ClipState {
    pub fn is_running(self) -> bool {
        matches!(self, ClipState::Sending | ClipState::Receiving)
    }
}

impl From<ClipFailure> for ClipState {
    fn from(why: ClipFailure) -> ClipState {
        ClipState::Failed(match why {
            ClipFailure::Cancelled => return ClipState::Cancelled { by_peer: true },
            ClipFailure::Replaced => return ClipState::Replaced,
            ClipFailure::NotAllowed => ClipProblem::NotAllowed,
            ClipFailure::Stalled => ClipProblem::Stalled,
            ClipFailure::WrongSize => ClipProblem::WrongSize,
            ClipFailure::Invalid => ClipProblem::Invalid,
            ClipFailure::WriteFailed => ClipProblem::WriteFailed,
            ClipFailure::Failed => ClipProblem::Failed,
        })
    }
}

/// A copy and one device it went to or came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipPeer {
    pub peer: DeviceId,
    pub state: ClipState,
    /// Bytes sent or received so far.
    pub done: u64,
}

/// One entry of the clipboard history for clients. It never goes into a log,
/// an event line or a report.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipInfo {
    /// Counted from 1 in each run of the service.
    pub id: u32,
    /// When it was copied or started to arrive, in Unix milliseconds.
    pub at_ms: u64,
    /// The device it came from; `None`: copied here.
    pub from: Option<DeviceId>,
    pub kind: ClipKind,
    /// The start of a text on one line, at most [`MAX_PREVIEW`] characters.
    pub preview: String,
    /// The names of the first [`MAX_NAMES`] files.
    pub names: Vec<String>,
    /// How many files.
    pub count: u32,
    /// Bytes of all of it.
    pub size: u64,
    /// Of an image; 0 while it arrives.
    pub width: u32,
    pub height: u32,
    /// The devices it went to, or the one it came from.
    pub peers: Vec<ClipPeer>,
    /// Why it was sent to nobody.
    pub problem: Option<ClipProblem>,
    /// Its content is still here, so it can be copied again.
    pub can_copy: bool,
    pub thumbnail: bool,
}

impl std::fmt::Debug for ClipInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipInfo")
            .field("id", &self.id)
            .field("from", &self.from)
            .field("kind", &self.kind)
            .field("count", &self.count)
            .field("size", &self.size)
            .field("peers", &self.peers)
            .field("problem", &self.problem)
            .finish_non_exhaustive()
    }
}

/// The start of `text` on one line: runs of white space as one space, control
/// and invisible characters dropped.
pub fn preview(text: &str) -> String {
    let mut out = String::new();
    let (mut count, mut space) = (0, false);
    for c in text.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if c.is_control() || invisible(c) {
            continue;
        }
        if count + usize::from(space) >= MAX_PREVIEW {
            break;
        }
        if std::mem::take(&mut space) {
            out.push(' ');
            count += 1;
        }
        out.push(c);
        count += 1;
    }
    out
}

/// What a peer's offer holds, if its parts make sense together and each is
/// within its limit: a text and at most one HTML and one RTF behind it, or one
/// PNG, or files. A file name is a leaf already: the sender made it one.
pub fn check_offer(offer: &ClipOffer) -> Result<ClipKind, ClipRefusal> {
    let fits = |size: u64, max: usize| match size {
        0 => Err(ClipRefusal::Invalid),
        size if size > max as u64 => Err(ClipRefusal::TooLarge),
        _ => Ok(()),
    };
    match offer.parts.as_slice() {
        [ClipPart::Png { size }] => {
            fits(*size, MAX_PNG)?;
            Ok(ClipKind::Image)
        }
        [ClipPart::Text { size }, formats @ ..] => {
            fits(*size, MAX_CLIPBOARD)?;
            match formats {
                [] => return Ok(ClipKind::Text),
                [ClipPart::Html { size } | ClipPart::Rtf { size }] => fits(*size, MAX_RICH)?,
                [ClipPart::Html { size: html }, ClipPart::Rtf { size: rtf }] => {
                    fits(*html, MAX_RICH)?;
                    fits(*rtf, MAX_RICH)?;
                }
                _ => return Err(ClipRefusal::Invalid),
            }
            Ok(ClipKind::FormattedText)
        }
        files @ [ClipPart::File { .. }, ..] => {
            if files.len() > MAX_CLIP_FILES {
                return Err(ClipRefusal::TooLarge);
            }
            let mut total = 0u64;
            for part in files {
                let ClipPart::File { name, size } = part else {
                    return Err(ClipRefusal::Invalid);
                };
                if name.is_empty() || name.len() > MAX_LEAF || name.contains(['/', '\\']) {
                    return Err(ClipRefusal::Invalid);
                }
                total = total.saturating_add(*size);
            }
            match total > MAX_CLIP_BYTES {
                true => Err(ClipRefusal::TooLarge),
                false => Ok(ClipKind::Files),
            }
        }
        _ => Err(ClipRefusal::Invalid),
    }
}

/// Pixels as RGBA, 8 bits each, top row first.
#[derive(Clone, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

fn image_error(what: impl std::fmt::Display) -> Error {
    Error::Clipboard(format!("image: {what}"))
}

/// Whether an image of this size is one that is shared.
pub fn image_fits(width: u32, height: u32) -> bool {
    width > 0 && height > 0 && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

pub fn encode_png(pixels: &Pixels) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, pixels.width, pixels.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(image_error)?;
    writer.write_image_data(&pixels.rgba).map_err(image_error)?;
    writer.finish().map_err(image_error)?;
    Ok(out)
}

/// Decodes a PNG, which may come from a peer. Its size is checked before any
/// memory for pixels is taken.
pub fn decode_png(png: &[u8]) -> Result<Pixels> {
    if png.len() > MAX_PNG {
        return Err(image_error("too large"));
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_ignore_text_chunk(true);
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let (width, height) = decoder.read_header_info().map_err(image_error)?.size();
    if !image_fits(width, height) {
        return Err(image_error("too many pixels"));
    }
    let mut reader = decoder.read_info().map_err(image_error)?;
    let size = reader.output_buffer_size();
    let mut data = vec![0; size.ok_or_else(|| image_error("too large"))?];
    let frame = reader.next_frame(&mut data).map_err(image_error)?;
    data.truncate(frame.buffer_size());
    let rgba = match frame.color_type {
        png::ColorType::Rgba => data,
        png::ColorType::GrayscaleAlpha => {
            let pairs = data.as_chunks::<2>().0.iter();
            pairs.flat_map(|&[g, a]| [g, g, g, a]).collect()
        }
        _ => return Err(image_error("unexpected pixels")),
    };
    if (frame.width, frame.height) != (width, height) || rgba.len() as u64 != area(width, height) {
        return Err(image_error("unexpected size"));
    }
    Ok(Pixels {
        width,
        height,
        rgba,
    })
}

/// Bytes of the pixels of an image.
fn area(width: u32, height: u32) -> u64 {
    u64::from(width) * u64::from(height) * 4
}

/// The picture small enough for [`THUMBNAIL`], as PNG. Each pixel is the
/// average of the ones it stands for, weighted by their opacity.
pub fn thumbnail(pixels: &Pixels) -> Result<Vec<u8>> {
    let (w, h) = (pixels.width, pixels.height);
    let scale = (f64::from(THUMBNAIL.0) / f64::from(w)).min(f64::from(THUMBNAIL.1) / f64::from(h));
    if scale >= 1.0 {
        return encode_png(pixels);
    }
    let small = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
    let (width, height) = (small(w), small(h));
    let span = |i: u32, from: u32, to: u32| {
        let at = |i: u32| (u64::from(i) * u64::from(from) / u64::from(to)) as usize;
        at(i)..at(i + 1).max(at(i) + 1)
    };
    let mut rgba = Vec::with_capacity(area(width, height) as usize);
    for y in 0..height {
        for x in 0..width {
            let (mut sum, mut count) = ([0u64; 4], 0u64);
            for row in span(y, h, height) {
                for column in span(x, w, width) {
                    let at = (row * w as usize + column) * 4;
                    let [r, g, b, a] = [0, 1, 2, 3].map(|i| u64::from(pixels.rgba[at + i]));
                    for (sum, value) in sum.iter_mut().zip([r * a, g * a, b * a, a]) {
                        *sum += value;
                    }
                    count += 1;
                }
            }
            let [r, g, b, a] = sum;
            rgba.extend([r, g, b].map(|c| (c / a.max(1)) as u8));
            rgba.push((a / count) as u8);
        }
    }
    encode_png(&Pixels {
        width,
        height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Different pixels everywhere, half of them see-through.
    fn noise(width: u32, height: u32) -> Pixels {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let rgba = (0..area(width, height)).map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        });
        Pixels {
            width,
            height,
            rgba: rgba.collect(),
        }
    }

    #[test]
    fn a_png_decodes_to_the_same_pixels() {
        let pixels = noise(31, 17);
        let png = encode_png(&pixels).unwrap();
        assert!(decode_png(&png).unwrap() == pixels);
        assert!(decode_png(&png[..png.len() / 2]).is_err(), "cut off");
        assert!(decode_png(b"GIF89a").is_err());
        assert!(decode_png(b"").is_err());
        // Grey, one bit a pixel: white, black.
        let mut grey = Vec::new();
        let mut encoder = png::Encoder::new(&mut grey, 2, 1);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::One);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[0b1000_0000]).unwrap();
        writer.finish().unwrap();
        let rgba = decode_png(&grey).unwrap().rgba;
        assert_eq!(rgba, [255, 255, 255, 255, 0, 0, 0, 255]);
    }

    /// A few bytes that claim a picture of many gigabytes.
    #[test]
    fn a_png_that_claims_too_many_pixels_is_refused() {
        let claim = |width: u32, height: u32| {
            let mut png = encode_png(&noise(1, 1)).unwrap();
            png[16..20].copy_from_slice(&width.to_be_bytes());
            png[20..24].copy_from_slice(&height.to_be_bytes());
            let mut crc = !0u32;
            for byte in &png[12..29] {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
                }
            }
            png[29..33].copy_from_slice(&(!crc).to_be_bytes());
            decode_png(&png).err().unwrap().to_string()
        };
        assert!(claim(8001, 8000).contains("too many pixels"));
        assert!(claim(i32::MAX as u32, i32::MAX as u32).contains("too many pixels"));
        assert!(!claim(8000, 1).contains("too many pixels"));
    }

    #[test]
    fn a_thumbnail_keeps_the_shape_and_fits_a_control_line() {
        let size = |width, height| {
            let png = thumbnail(&noise(width, height)).unwrap();
            let small = decode_png(&png).unwrap();
            (small.width, small.height)
        };
        assert_eq!(size(960, 540), (240, 135));
        assert_eq!(size(100, 1500), (10, 150));
        assert_eq!(size(20, 10), (20, 10));
        assert_eq!(size(4000, 1), (240, 1));
        // The largest, with bytes that do not compress.
        let largest = thumbnail(&noise(240, 150)).unwrap();
        let reply = crate::control::ServerMessage::Ok {
            id: u64::MAX,
            ok: crate::control::Reply::Image(crate::control::Picture(largest)),
        };
        let line = serde_json::to_vec(&reply).unwrap();
        assert!(line.len() < crate::control::MAX_LINE, "{}", line.len());
        // Two colours meet in the middle; what is see-through has no weight.
        let mut stripes = noise(480, 300);
        for (i, pixel) in stripes.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *pixel = [[200, 0, 0, 255], [0, 99, 99, 0]][i % 2];
        }
        let small = decode_png(&thumbnail(&stripes).unwrap()).unwrap();
        assert_eq!(small.rgba[..4], [200, 0, 0, 127]);
    }

    #[test]
    fn previews_are_one_short_line() {
        assert_eq!(preview("  one\r\n\ttwo\u{202e}\u{7} 3  "), "one two 3");
        assert_eq!(preview("\n \u{200b}"), "");
        assert_eq!(preview(&"é".repeat(500)).chars().count(), 200);
        assert_eq!(preview(&"ab ".repeat(500)).chars().count(), 200);
    }

    #[test]
    fn offers_are_checked_whole() {
        use ClipPart::*;
        let check = |parts: Vec<ClipPart>| check_offer(&ClipOffer { parts });
        let file = |name: &str, size| File {
            name: name.into(),
            size,
        };
        let (text, html, rtf) = (Text { size: 1 }, Html { size: 1 }, Rtf { size: 1 });
        assert_eq!(check(vec![text.clone()]), Ok(ClipKind::Text));
        let formatted = [
            vec![text.clone(), html.clone()],
            vec![text.clone(), rtf.clone()],
            vec![text.clone(), html.clone(), rtf.clone()],
        ];
        for parts in formatted {
            assert_eq!(check(parts), Ok(ClipKind::FormattedText));
        }
        assert_eq!(check(vec![Png { size: 67_108_864 }]), Ok(ClipKind::Image));
        let hundred = vec![file("a", 2_000_000); 100];
        assert_eq!(check(hundred.clone()), Ok(ClipKind::Files));
        assert_eq!(check(vec![file("empty", 0)]), Ok(ClipKind::Files));

        let too_large = [
            vec![Text { size: 1_048_577 }],
            vec![text.clone(), Html { size: 4_194_305 }],
            vec![text.clone(), html.clone(), Rtf { size: u64::MAX }],
            vec![Png { size: 67_108_865 }],
            vec![file("a", 200_000_001)],
            vec![file("a", u64::MAX), file("b", 1)],
            [hundred, vec![file("a", 0)]].concat(),
        ];
        for parts in too_large {
            assert_eq!(check(parts), Err(ClipRefusal::TooLarge));
        }
        let invalid = [
            vec![],
            vec![Text { size: 0 }],
            vec![html.clone()],
            vec![rtf.clone(), text.clone()],
            vec![text.clone(), rtf.clone(), html.clone()],
            vec![text.clone(), html.clone(), html.clone()],
            vec![text.clone(), Png { size: 1 }],
            vec![Png { size: 1 }, Png { size: 1 }],
            vec![file("a", 1), text.clone()],
            vec![file("", 1)],
            vec![file("../a", 1)],
            vec![file("a\\b", 1)],
            vec![file(&"x".repeat(201), 1)],
        ];
        for (i, parts) in invalid.into_iter().enumerate() {
            assert_eq!(check(parts), Err(ClipRefusal::Invalid), "{i}");
        }
    }

    #[test]
    fn debug_output_hides_what_was_copied() {
        let info = ClipInfo {
            id: 1,
            at_ms: 0,
            from: None,
            kind: ClipKind::Text,
            preview: "secret".into(),
            names: vec!["secret.txt".into()],
            count: 1,
            size: 6,
            width: 0,
            height: 0,
            peers: Vec::new(),
            problem: None,
            can_copy: true,
            thumbnail: false,
        };
        assert!(!format!("{info:?}").contains("secret"));
        let name = "secret.txt".to_string();
        let offer = ClipOffer {
            parts: vec![ClipPart::File { name, size: 1 }],
        };
        let open = crate::protocol::StreamOpen::Clip(offer);
        assert!(!format!("{open:?}").contains("secret"));
    }
}
