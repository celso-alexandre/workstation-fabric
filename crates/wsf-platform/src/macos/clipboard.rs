//! The general pasteboard as plain text. Every call runs in its own
//! autorelease pool. Reading the change count and the types does not read
//! the content, so it never asks the user on macOS 15.4 and later; reading
//! the string may.
//!
//! Verification: type-checked only.

use objc2::rc::autoreleasepool;
use objc2::runtime::NSObjectProtocol;
use objc2::sel;
use objc2_app_kit::{NSPasteboard, NSPasteboardAccessBehavior, NSPasteboardTypeString};
use objc2_foundation::NSString;
use wsf_core::{Clipboard, Error, Result};

use crate::clipboard_marks::macos_secret;

struct MacClipboard;

/// The general pasteboard.
pub fn clipboard() -> Result<Box<dyn Clipboard>> {
    Ok(Box::new(MacClipboard))
}

impl Clipboard for MacClipboard {
    fn changes(&mut self) -> u64 {
        autoreleasepool(|_| NSPasteboard::generalPasteboard().changeCount() as u64)
    }

    fn read(&mut self) -> Result<Option<String>> {
        autoreleasepool(|_| {
            let pasteboard = NSPasteboard::generalPasteboard();
            let Some(types) = pasteboard.types() else {
                return Ok(None);
            };
            let types: Vec<String> = types.to_vec().iter().map(|t| t.to_string()).collect();
            if macos_secret(types.iter().map(String::as_str)) {
                return Ok(None);
            }
            // SAFETY: an immutable static of AppKit.
            let string = unsafe { NSPasteboardTypeString };
            Ok(pasteboard.stringForType(string).map(|s| s.to_string()))
        })
    }

    fn write(&mut self, text: &str) -> Result<()> {
        autoreleasepool(|_| {
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard.clearContents();
            // SAFETY: an immutable static of AppKit.
            let string = unsafe { NSPasteboardTypeString };
            if pasteboard.setString_forType(&NSString::from_str(text), string) {
                Ok(())
            } else {
                Err(Error::Clipboard("the pasteboard refused the text".into()))
            }
        })
    }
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
