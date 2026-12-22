//! Puts the app icon into `wsf-app.exe` as resource 1, the one GPUI loads for its windows; the
//! taskbar and the shortcuts take it from the program too.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    windows_icon();
}

/// Does nothing when the target is another system (`scripts/macos-typecheck/run.sh`).
#[cfg(windows)]
fn windows_icon() {
    let target = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target != "windows" {
        return;
    }
    for file in ["icons/wsf-app.rc", "icons/workstation-fabric.ico"] {
        println!("cargo:rerun-if-changed={file}");
    }
    embed_resource::compile("icons/wsf-app.rc", embed_resource::NONE)
        .manifest_required()
        .expect("the app icon could not be put into wsf-app.exe");
}
