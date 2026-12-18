//! The app icon, drawn in code: a rounded blue square with two white
//! monitors, on a grid of 32 by 32 units. The tray draws it at 32 pixels;
//! `examples/icons.rs` writes the PNGs the installers use
//! (`icons/README.md`).

/// Sides of the design grid.
const GRID: f32 = 32.0;

/// The icon as RGBA rows, `side` pixels square. The design fills a centred
/// square of `side - 2 * margin` pixels. Each pixel averages `samples` by
/// `samples` points: 1 draws hard edges (the tray's icon at 32 pixels), more
/// smooth the corners of other sizes. With `template` (the macOS menu bar)
/// the monitors are black on transparent.
pub fn rgba(side: usize, margin: usize, samples: usize, template: bool) -> Vec<u8> {
    let (back, fore) = if template {
        ([0, 0, 0, 0], [0, 0, 0, 255])
    } else {
        ([0x25, 0x63, 0xeb, 0xff], [0xff; 4])
    };
    let scale = GRID / side.saturating_sub(2 * margin).max(1) as f32;
    let mut pixels = Vec::with_capacity(side * side * 4);
    for y in 0..side {
        for x in 0..side {
            // Premultiplied colour and alpha, summed over the samples.
            let mut sum = [0f32; 4];
            for sy in 0..samples {
                for sx in 0..samples {
                    let at = |p: usize, s: usize| {
                        (p as f32 + (s as f32 + 0.5) / samples as f32 - margin as f32) * scale
                    };
                    let color = color_at(at(x, sx), at(y, sy), back, fore);
                    let alpha = f32::from(color[3]);
                    for (total, channel) in sum[..3].iter_mut().zip(color) {
                        *total += f32::from(channel) * alpha;
                    }
                    sum[3] += alpha;
                }
            }
            let alpha = sum[3];
            if alpha == 0.0 {
                pixels.extend([0; 4]);
            } else {
                pixels.extend([
                    (sum[0] / alpha).round() as u8,
                    (sum[1] / alpha).round() as u8,
                    (sum[2] / alpha).round() as u8,
                    (alpha / (samples * samples) as f32).round() as u8,
                ]);
            }
        }
    }
    pixels
}

/// The colour at the point (`u`, `v`) of the grid: a monitor in `fore` over
/// the rounded square in `back`, transparent outside.
fn color_at(u: f32, v: f32, back: [u8; 4], fore: [u8; 4]) -> [u8; 4] {
    for (left, right) in [(4.0, 16.0), (17.0, 29.0)] {
        // A frame two units wide, on a stand and a base.
        let screen = (left..right).contains(&u)
            && (9.0..20.0).contains(&v)
            && (v < 11.0 || v >= 18.0 || u < left + 2.0 || u >= right - 2.0);
        let mid = ((left + right - 1.0) / 2.0).floor();
        let stand = (mid..mid + 2.0).contains(&u) && (20.0..23.0).contains(&v);
        let base = (mid - 2.0..mid + 4.0).contains(&u) && (23.0..24.0).contains(&v);
        if screen || stand || base {
            return fore;
        }
    }
    // Distance from the nearest corner's centre, outside the middle.
    let radius = 7.0;
    let (dx, dy) = (
        u - u.clamp(radius, GRID - radius),
        v - v.clamp(radius, GRID - radius),
    );
    if dx * dx + dy * dy <= radius * radius {
        back
    } else {
        [0; 4]
    }
}
