//! Against a real clipboard, that of a private headless compositor or X
//! server (`scripts/linux-wlroots-test.sh`) or of a test machine: whoever
//! runs it loses what is on the clipboard.

use wsf_core::clip::{Pixels, encode_png};

use super::*;

/// Waits for a change after `before` and reads.
fn next(clipboard: &mut dyn Clipboard, before: u64) -> Option<Clip> {
    let start = Instant::now();
    while clipboard.changes() == before {
        assert!(start.elapsed() < Duration::from_secs(5), "no change seen");
        std::thread::sleep(Duration::from_millis(5));
    }
    clipboard.read().unwrap()
}

#[test]
#[ignore = "replaces what is on the clipboard; set WSF_CLIPBOARD_TESTS=1"]
fn two_programs_share_the_clipboard() {
    if std::env::var("WSF_CLIPBOARD_TESTS").as_deref() != Ok("1") {
        eprintln!("skipped: set WSF_CLIPBOARD_TESTS=1 where nobody uses the clipboard");
        return;
    }
    let (mut a, mut b) = (clipboard().unwrap(), clipboard().unwrap());
    // Noise, so that the PNG is large: X11 sends it in pieces.
    let mut seed = 1u32;
    let noise = std::iter::from_fn(|| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        Some((seed >> 24) as u8)
    });
    let pixels = Pixels {
        width: 1024,
        height: 512,
        rgba: noise.take(1024 * 512 * 4).collect(),
    };
    let clips = [
        Clip::text("one\ntwo é 日本"),
        Clip::text("long ".repeat(200_000)),
        Clip {
            html: Some("<meta charset='utf-8'><b>é</b>".into()),
            rtf: Some(br"{\rtf1 x}".to_vec()),
            ..Clip::text("é")
        },
        Clip {
            png: Some(encode_png(&pixels).unwrap()),
            ..Clip::default()
        },
        Clip {
            files: vec!["/tmp/a b.txt".into(), "/tmp/é#1.txt".into()],
            ..Clip::default()
        },
    ];
    for clip in clips {
        for _ in 0..2 {
            let (own, other) = (a.changes(), b.changes());
            a.write(&clip).unwrap();
            let after = a.changes();
            assert_ne!(after, own, "a write is a change, seen when it returns");
            assert!(next(b.as_mut(), other) == Some(clip.clone()));
            assert!(a.read().unwrap() == Some(clip.clone()), "its own content");
            assert_eq!(a.changes(), after, "one write, one change");
            std::mem::swap(&mut a, &mut b);
        }
    }
}
