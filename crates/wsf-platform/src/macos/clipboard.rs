//! The general pasteboard: text (`public.utf8-plain-text`) with its HTML and
//! RTF, images (`public.png`, else `public.tiff`) and files
//! (`public.file-url`), and the types apps use to mark content as private,
//! which are checked before anything else is read. Every call runs in its own
//! autorelease pool. Reading the change count and the types does not read the
//! content, so it never asks the user on macOS 15.4 and later; reading the
//! content may.
//!
//! Verification: the test, on a pasteboard of its own, passed on a macOS runner.

use std::path::PathBuf;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::sel;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardAccessBehavior,
    NSPasteboardType, NSPasteboardTypeFileURL, NSPasteboardTypeHTML, NSPasteboardTypePNG,
    NSPasteboardTypeRTF, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString, NSURL};
use wsf_core::clip::{Clip, MAX_CLIP_FILES, MAX_PNG, MAX_RICH, image_fits};
use wsf_core::protocol::MAX_CLIPBOARD;
use wsf_core::{Clipboard, Error, Result};

use crate::clip_formats::html_for_macos;
use crate::clipboard_marks::macos_secret;

/// `name`: `None` is the general pasteboard; tests name one of their own.
struct MacClipboard {
    name: Option<String>,
}

/// The general pasteboard.
pub fn clipboard() -> Result<Box<dyn Clipboard>> {
    Ok(Box::new(MacClipboard { name: None }))
}

impl MacClipboard {
    fn pasteboard(&self) -> Retained<NSPasteboard> {
        match &self.name {
            Some(name) => NSPasteboard::pasteboardWithName(&NSString::from_str(name)),
            None => NSPasteboard::generalPasteboard(),
        }
    }
}

impl Clipboard for MacClipboard {
    fn changes(&mut self) -> u64 {
        autoreleasepool(|_| self.pasteboard().changeCount() as u64)
    }

    fn read(&mut self) -> Result<Option<Clip>> {
        autoreleasepool(|_| {
            let pasteboard = self.pasteboard();
            let Some(types) = pasteboard.types() else {
                return Ok(None);
            };
            let types: Vec<String> = types.to_vec().iter().map(|t| t.to_string()).collect();
            if macos_secret(types.iter().map(String::as_str)) {
                return Ok(None);
            }
            let files = files(&pasteboard);
            if !files.is_empty() {
                return Ok(Some(Clip {
                    files,
                    ..Clip::default()
                }));
            }
            // SAFETY: immutable statics of AppKit.
            let (string, html, rtf) = unsafe {
                (
                    NSPasteboardTypeString,
                    NSPasteboardTypeHTML,
                    NSPasteboardTypeRTF,
                )
            };
            let text = pasteboard.stringForType(string);
            if let Some(text) = text.filter(|text| text.length() > 0) {
                // Every UTF-16 unit is at least one UTF-8 byte.
                let too_large = text.length() > MAX_CLIPBOARD;
                let text = match too_large {
                    true => text.substringToIndex(MAX_CLIPBOARD + 1),
                    false => text,
                };
                let html = data(&pasteboard, html, MAX_RICH);
                return Ok(Some(Clip {
                    html: html.and_then(|html| String::from_utf8(html).ok()),
                    rtf: data(&pasteboard, rtf, MAX_RICH),
                    ..Clip::text(text.to_string())
                }));
            }
            image(&pasteboard)
        })
    }

    fn write(&mut self, clip: &Clip) -> Result<()> {
        autoreleasepool(|_| {
            let pasteboard = self.pasteboard();
            pasteboard.clearContents();
            let mut done = true;
            if !clip.files.is_empty() {
                let url = |path: &PathBuf| {
                    let path = NSString::from_str(&path.to_string_lossy());
                    ProtocolObject::<dyn NSPasteboardWriting>::from_retained(
                        NSURL::fileURLWithPath(&path),
                    )
                };
                let urls: Vec<_> = clip.files.iter().map(url).collect();
                done &= pasteboard.writeObjects(&NSArray::from_retained_slice(&urls));
            }
            // SAFETY: immutable statics of AppKit.
            let (string, html, rtf, png) = unsafe {
                (
                    NSPasteboardTypeString,
                    NSPasteboardTypeHTML,
                    NSPasteboardTypeRTF,
                    NSPasteboardTypePNG,
                )
            };
            if let Some(text) = &clip.text {
                done &= pasteboard.setString_forType(&NSString::from_str(text), string);
            }
            let page = clip.html.as_deref().map(html_for_macos);
            let data = [
                (page.as_deref().map(str::as_bytes), html),
                (clip.rtf.as_deref(), rtf),
                (clip.png.as_deref(), png),
            ];
            for (bytes, kind) in data {
                if let Some(bytes) = bytes {
                    let data = NSData::with_bytes(bytes);
                    done &= pasteboard.setData_forType(Some(&data), kind);
                }
            }
            match done {
                true => Ok(()),
                false => Err(Error::Clipboard(
                    "the pasteboard refused the content".into(),
                )),
            }
        })
    }
}

/// The paths of the first files on the pasteboard, one more than are shared.
/// Finder gives references by number, which are resolved to paths.
fn files(pasteboard: &NSPasteboard) -> Vec<PathBuf> {
    // SAFETY: an immutable static of AppKit.
    let kind = unsafe { NSPasteboardTypeFileURL };
    let items = pasteboard.pasteboardItems();
    let items = items.map(|items| items.to_vec()).unwrap_or_default();
    items
        .iter()
        .filter_map(|item| {
            let url = NSURL::URLWithString(&*item.stringForType(kind)?)?;
            let path = url.filePathURL()?.path()?;
            Some(PathBuf::from(path.to_string()))
        })
        .take(MAX_CLIP_FILES + 1)
        .collect()
}

/// The data of a type, unless it is over `max` bytes.
fn data(pasteboard: &NSPasteboard, kind: &NSPasteboardType, max: usize) -> Option<Vec<u8>> {
    let data = pasteboard.dataForType(kind)?;
    (data.len() <= max).then(|| data.to_vec())
}

/// The image on the pasteboard as PNG. Screenshots are PNG; many apps give only
/// TIFF.
fn image(pasteboard: &NSPasteboard) -> Result<Option<Clip>> {
    let clip = |png| {
        Ok(Some(Clip {
            png: Some(png),
            ..Clip::default()
        }))
    };
    let too_large = Clip {
        image_too_large: true,
        ..Clip::default()
    };
    // SAFETY: immutable statics of AppKit.
    let (png, tiff) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
    if let Some(data) = pasteboard.dataForType(png) {
        return match data.len() <= MAX_PNG {
            true => clip(data.to_vec()),
            false => Ok(Some(too_large)),
        };
    }
    let Some(data) = pasteboard.dataForType(tiff) else {
        return Ok(None);
    };
    let unusable = || Error::Clipboard("the image cannot be converted".into());
    let image = NSBitmapImageRep::imageRepWithData(&data).ok_or_else(unusable)?;
    let side = |n: isize| u32::try_from(n).unwrap_or(0);
    if !image_fits(side(image.pixelsWide()), side(image.pixelsHigh())) {
        return Ok(Some(too_large));
    }
    // SAFETY: no properties, so none has a wrong type.
    let png = unsafe {
        image.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    };
    clip(png.ok_or_else(unusable)?.to_vec())
}

/// Whether this process may read the general pasteboard without a paste and
/// without asking. macOS before 15.4 has no such setting. A process that
/// never asked reports the default behavior; it is counted as granted.
pub(super) fn paste_allowed() -> bool {
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        if !pasteboard.respondsToSelector(sel!(accessBehavior)) {
            return true;
        }
        !matches!(
            pasteboard.accessBehavior(),
            NSPasteboardAccessBehavior::Ask | NSPasteboardAccessBehavior::AlwaysDeny
        )
    })
}

#[cfg(test)]
mod tests {
    use wsf_core::clip::{Pixels, encode_png};

    use super::*;

    /// On a pasteboard only this test knows, never the user's.
    #[test]
    fn everything_comes_back_from_a_pasteboard_of_its_own() {
        let own = NSPasteboard::pasteboardWithUniqueName();
        let mut clipboard = MacClipboard {
            name: Some(own.name().to_string()),
        };
        let pixels = Pixels {
            width: 2,
            height: 1,
            rgba: vec![1, 2, 3, 255, 4, 5, 6, 255],
        };
        let clips = [
            Clip::text("one\ntwo é 日本"),
            Clip {
                html: Some("<meta charset='utf-8'><b>é</b>".into()),
                rtf: Some(br"{\rtf1 x}".to_vec()),
                ..Clip::text("é")
            },
            Clip {
                png: Some(encode_png(&pixels).unwrap()),
                ..Clip::default()
            },
        ];
        for clip in clips {
            let before = clipboard.changes();
            clipboard.write(&clip).unwrap();
            assert_ne!(clipboard.changes(), before);
            let back = clipboard.read().unwrap().unwrap_or_default();
            assert_eq!(back.text, clip.text);
            assert_eq!(back.html, clip.html);
            assert_eq!(back.rtf, clip.rtf);
            assert_eq!(back.png, clip.png);
            assert!(back == clip, "files or a mark that were not there");
        }

        // A file URL spells the é of a path as two characters, so the paths
        // that come back are compared by the files they open.
        let folder = std::env::temp_dir().join(format!("wsf-pasteboard-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let names = ["a b.txt", "é#1.txt"];
        let files: Vec<PathBuf> = names.iter().map(|name| folder.join(name)).collect();
        for (file, name) in files.iter().zip(names) {
            std::fs::write(file, name).unwrap();
        }
        let clip = Clip {
            files,
            ..Clip::default()
        };
        clipboard.write(&clip).unwrap();
        let back = clipboard.read().unwrap().unwrap_or_default();
        let opened = back.files.iter().map(std::fs::read_to_string);
        let opened: Vec<String> = opened.collect::<Result<_, _>>().unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(opened, names);
        assert!(back.text.is_none() && back.png.is_none());

        own.clearContents();
        let secret = NSString::from_str("org.nspasteboard.ConcealedType");
        // SAFETY: an immutable static of AppKit.
        let string = unsafe { NSPasteboardTypeString };
        own.setString_forType(&NSString::from_str("x"), string);
        assert!(clipboard.read().unwrap() == Some(Clip::text("x")));
        own.setString_forType(&NSString::from_str(""), &secret);
        assert!(clipboard.read().unwrap().is_none());
        own.clearContents();
    }
}
