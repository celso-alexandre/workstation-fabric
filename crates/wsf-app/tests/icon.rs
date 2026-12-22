//! The Windows program carries the app icon, for its windows, the taskbar and the shortcuts.
#![cfg(windows)]

#[test]
fn the_program_holds_every_image_of_the_icon() {
    let exe = std::fs::read(env!("CARGO_BIN_EXE_wsf-app")).unwrap();
    for side in [16, 24, 32, 48, 64, 128, 256] {
        let png = format!(
            "{}/icons/png/workstation-fabric-{side}.png",
            env!("CARGO_MANIFEST_DIR")
        );
        let png = std::fs::read(png).unwrap();
        assert!(exe.windows(png.len()).any(|w| w == png), "{side} pixels");
    }
}
