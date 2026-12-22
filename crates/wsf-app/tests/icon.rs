//! The Windows program carries the app icon, for its windows, the taskbar and the shortcuts.
#![cfg(windows)]

#[test]
fn the_program_holds_the_title_bar_and_the_taskbar_icon() {
    let exe = std::fs::read(env!("CARGO_BIN_EXE_wsf-app")).unwrap();
    for side in [16, 32] {
        let png = format!(
            "{}/icons/png/workstation-fabric-{side}.png",
            env!("CARGO_MANIFEST_DIR")
        );
        let png = std::fs::read(png).unwrap();
        assert!(exe.windows(png.len()).any(|w| w == png), "{side} pixels");
    }
}
