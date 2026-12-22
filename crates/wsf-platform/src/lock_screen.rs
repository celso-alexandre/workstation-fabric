//! Typing on the lock screen of a Windows PC from a peer that may control it
//! (DECISIONS.md D85). Windows gives the password page to the system alone, so
//! this takes a service, which only an administrator can install. It is not
//! there until somebody installs it, and it opens nothing by itself: the
//! password is still typed by the person at the peer.
//!
//! - The user's `wsf` ([`crate::injector`]) hands over what a peer types while
//!   the password page has the input, and nothing else.
//! - The service (`wsf lock-screen serve`, LocalSystem) starts a helper in the
//!   session at the PC's own screen while somebody is signed in there.
//! - The helper (`wsf lock-screen helper`) takes the input from a pipe that
//!   only that user can write to, and types it, on the password page only
//!   ([`may_type`]).
//!
//! Both run from a copy of `wsf.exe` in Program Files. Programs of the user can
//! replace the installed app, so the system must never start that one.
//!
//! What can be decided without Windows is here, compiled and tested on every
//! OS; the rest is in `windows/lock_screen.rs`.

use wsf_core::kvm::InjectEvent;
use wsf_core::protocol::Button;

pub use crate::mac_microphone::Change;
#[cfg(windows)]
pub use crate::windows::lock_screen::{apply, change, helper, installed, serve};

/// The version of the installed copy, not of the app: raised only when that
/// copy has to be replaced, because that takes an administrator every time.
pub const VERSION: &str = "1";

/// Only Windows has it.
#[cfg(not(windows))]
pub fn installed() -> Option<String> {
    None
}

/// Only Windows has it.
#[cfg(not(windows))]
pub fn change(_: Change) -> Result<(), String> {
    Err("Only Windows needs a service for that.".into())
}

/// What the app offers, given the version that is installed.
pub fn offers(installed: Option<&str>) -> Vec<Change> {
    crate::mac_microphone::offers(Some(VERSION), installed)
}

/// Bytes of an event on the pipe: what it is and two numbers.
pub(crate) const FRAME: usize = 9;

const BUTTONS: [Button; 5] = [
    Button::Left,
    Button::Right,
    Button::Middle,
    Button::Back,
    Button::Forward,
];

pub(crate) fn encode(event: &InjectEvent) -> [u8; FRAME] {
    let (tag, a, b) = match *event {
        InjectEvent::Key { usage, down } => (0, usage.into(), down.into()),
        InjectEvent::Button { button, down } => {
            let index = BUTTONS.iter().position(|b| *b == button);
            (1, index.map_or(-1, |i| i as i32), down.into())
        }
        InjectEvent::Scroll { dx, dy } => (2, dx, dy),
        InjectEvent::MoveTo { x, y } => (3, x, y),
    };
    let mut frame = [tag; FRAME];
    frame[1..5].copy_from_slice(&a.to_le_bytes());
    frame[5..].copy_from_slice(&b.to_le_bytes());
    frame
}

/// `None`: nothing that [`encode`] writes. The helper runs as the system and
/// reads this from a program of the user.
pub(crate) fn decode(frame: &[u8; FRAME]) -> Option<InjectEvent> {
    let [tag, a @ .., b0, b1, b2, b3] = *frame;
    let (a, b) = (i32::from_le_bytes(a), i32::from_le_bytes([b0, b1, b2, b3]));
    let down = || match b {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    Some(match tag {
        0 => InjectEvent::Key {
            usage: a.try_into().ok()?,
            down: down()?,
        },
        1 => InjectEvent::Button {
            button: *BUTTONS.get(usize::try_from(a).ok()?)?,
            down: down()?,
        },
        2 => InjectEvent::Scroll { dx: a, dy: b },
        3 => InjectEvent::MoveTo { x: a, y: b },
        _ => return None,
    })
}

/// Whether the helper may type now. The questions of Windows for an
/// administrator ("Do you want to allow this app to make changes?") stand on
/// the same desktop as the password page. Whatever the user runs can ask one
/// and write to the pipe, and would answer it itself: so never while the
/// screen is not locked, nor while such a question waits. `None`: Windows did
/// not say.
pub(crate) fn may_type(
    locked: Option<bool>,
    input_desktop: Option<&str>,
    question: Option<bool>,
) -> bool {
    locked == Some(true)
        && question == Some(false)
        && input_desktop.is_some_and(|name| name.eq_ignore_ascii_case("Winlogon"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_password_page_gets_input() {
        let page = (Some(true), Some("Winlogon"), Some(false));
        assert!(may_type(page.0, page.1, page.2));
        // An administrator's question while the PC is in use, and one that
        // waits behind the lock screen.
        assert!(!may_type(Some(false), page.1, Some(true)));
        assert!(!may_type(Some(false), page.1, Some(false)));
        assert!(!may_type(page.0, page.1, Some(true)));
        // The user's own desktop, and the lock screen's picture on it.
        assert!(!may_type(page.0, Some("Default"), page.2));
        // Windows did not answer.
        assert!(!may_type(None, page.1, page.2));
        assert!(!may_type(page.0, None, page.2));
        assert!(!may_type(page.0, page.1, None));
    }

    #[test]
    fn the_pipe_carries_every_event_and_refuses_the_rest() {
        let mut events = vec![
            InjectEvent::Key {
                usage: 0xffff,
                down: true,
            },
            InjectEvent::Key {
                usage: 4,
                down: false,
            },
            InjectEvent::Scroll { dx: -120, dy: 240 },
            InjectEvent::MoveTo {
                x: i32::MIN,
                y: i32::MAX,
            },
        ];
        events.extend(BUTTONS.map(|button| InjectEvent::Button { button, down: true }));
        for event in events {
            assert_eq!(decode(&encode(&event)), Some(event));
        }
        let frame = |tag, a: i32, b: i32| {
            let mut frame = [tag; FRAME];
            frame[1..5].copy_from_slice(&a.to_le_bytes());
            frame[5..].copy_from_slice(&b.to_le_bytes());
            frame
        };
        for bad in [
            frame(0, 0x1_0000, 1),
            frame(0, -1, 1),
            frame(0, 4, 2),
            frame(1, 5, 1),
            frame(1, -1, 0),
            frame(4, 0, 0),
        ] {
            assert_eq!(decode(&bad), None, "{bad:?}");
        }
    }
}
