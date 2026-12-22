//! The viewer's panel on a real screen of a Mac: the secondary screen if
//! there is one, else the main one, covered for 3 s with generated pictures,
//! first at the screen's own pixel size, then at 1024x768 on black. It must
//! not take the focus, and it must be gone afterwards.
//!
//! AppKit needs the main thread, which the test harness keeps for itself, so
//! this is a program of its own. Gated so that machines nobody watches skip
//! it; on a Mac:
//!
//! ```text
//! WSF_LIVE_GPU_TESTS=1 cargo test -p wsf-platform --test macos_window
//! ```

#[cfg(target_os = "macos")]
fn main() {
    if std::env::var("WSF_LIVE_GPU_TESTS").as_deref() != Ok("1") {
        println!("skipped: set WSF_LIVE_GPU_TESTS=1 to cover a screen for 3 s");
        return;
    }
    let shown = wsf_platform::with_app(
        || {},
        || {
            let screens = wsf_platform::screens()?;
            let secondary = screens.iter().find(|screen| !screen.primary);
            let monitor = *secondary.or(screens.first()).expect("a screen");
            let viewer = wsf_platform::display_viewer()?;
            let mode = viewer.native_mode(&monitor);
            println!("decoders {:?}", viewer.decoders());
            println!("{monitor:?}: {}x{} pixels", mode.width, mode.height);
            wsf_platform::show_test_pictures(&monitor, (mode.width, mode.height), 3)
        },
    );
    if let Err(e) = shown {
        eprintln!("failed: {e}");
        std::process::exit(1);
    }
    println!("ok: shown for 3 s without the focus, and closed");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
