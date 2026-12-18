//! Writes the app icon's PNGs (`wsf_app::icon`) for the installers:
//! `<dir>/png/workstation-fabric-N.png` for Windows and Linux and
//! `<dir>/png/macos/workstation-fabric-N.png`, inset on Apple's icon grid,
//! for macOS. Then `cargo run -p xtask -- icons --dir <dir>` packs them into
//! the `.ico` and the `.icns`. See `icons/README.md`.
//!
//! cargo run -p wsf-app --example icons -- crates/wsf-app/icons

use std::path::{Path, PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(std::env::args().nth(1).ok_or("usage: icons <dir>")?);
    let png = dir.join("png");
    for side in [16, 24, 32, 48, 64, 128, 256, 512] {
        write(&png, side, 0)?;
    }
    // Apple's grid draws the icon's body at 824 of 1024 pixels.
    for side in [16, 32, 64, 128, 256, 512, 1024] {
        write(&png.join("macos"), side, (side * 100 + 512) / 1024)?;
    }
    Ok(())
}

fn write(folder: &Path, side: usize, margin: usize) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(folder)?;
    let pixels = wsf_app::icon::rgba(side, margin, 4, false);
    let path = folder.join(format!("workstation-fabric-{side}.png"));
    let size = u32::try_from(side)?;
    image::save_buffer(&path, &pixels, size, size, image::ExtendedColorType::Rgba8)?;
    println!("{}", path.display());
    Ok(())
}
