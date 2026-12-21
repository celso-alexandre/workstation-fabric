# App icon

Two screens leaning toward each other like the pages of an open book, joined
by one ribbon that turns over between them, on a dark rounded square. It is
drawn in code (`src/icon.rs`) on a grid of 32 by 32 units. The tray draws it at
32 pixels; the macOS menu bar gets a template of it (black frames, the ribbon
half transparent). These files are the same drawing at other sizes for the
installers.

| File | What it is |
|---|---|
| `png/workstation-fabric-N.png` | the icon at N pixels, for the Linux packages and the `.ico` |
| `png/macos/workstation-fabric-N.png` | the icon on Apple's grid (the square at 824 of 1024 pixels, centred), for the `.icns` |
| `workstation-fabric.ico` | `png/` up to 256 pixels; used by the Windows setup |
| `workstation-fabric.icns` | `png/macos/`; used by the macOS app |

Sizes: 16, 24, 32, 48, 64, 128, 256 and 512 in `png/`; 16, 32, 64, 128, 256,
512 and 1024 in `png/macos/`. Each pixel averages 4 by 4 points of the drawing,
which smooths the edges; the tray does the same. Made with:

```sh
cargo run -p wsf-app --example icons -- crates/wsf-app/icons
cargo run -p xtask -- icons --dir crates/wsf-app/icons
```

Change the drawing in `src/icon.rs`, then run both again: a test of the
release tool requires that the `.ico` and the `.icns` hold exactly these PNGs.
