//! The app icon, drawn in code: two screens that lean toward each other like
//! the pages of an open book, joined by one ribbon that turns over between
//! them, on a dark rounded square. Coordinates are units of a 32 by 32 grid.
//! The tray draws it at 32 pixels; `examples/icons.rs` writes the PNGs the
//! installers use (`icons/README.md`).

/// Sides of the design grid.
const GRID: f32 = 32.0;
/// Corner radius of the rounded square.
const RADIUS: f32 = 7.0;

/// The left screen; the right one is its mirror image. Its outer side is
/// taller than its inner side, so the two seem to turn toward each other.
const OUTER: f32 = 3.0;
const INNER: f32 = 15.1;
const OUTER_TOP: f32 = 8.8;
const OUTER_BOTTOM: f32 = 23.2;
const INNER_TOP: f32 = 11.0;
const INNER_BOTTOM: f32 = 21.0;
/// Width of a screen's frame and the radius of its outer corners.
const FRAME: f32 = 1.0;
const CORNER: f32 = 1.6;

/// Half the ribbon's width, and where it turns over: half a turn around its
/// middle line, so its back shows for a moment after it is edge-on.
const HALF_WIDTH: f32 = 2.0;
const TWIST_START: f32 = 11.5;
const TWIST_END: f32 = 18.5;
/// Where the ribbon's depth axis lands on the grid: the ribbon is seen a
/// little from the side and from above, so edge-on it is a slanted strip.
const SLANT: [f32; 2] = [0.5, 0.25];

const BACK_TOP: [u8; 3] = [0x11, 0x18, 0x27];
const BACK_BOTTOM: [u8; 3] = [0x0b, 0x12, 0x20];
const FRAME_COLOR: [u8; 3] = [0xcb, 0xd5, 0xe1];
const SCREEN: [u8; 3] = [0x13, 0x23, 0x4a];
const RIBBON_LIGHT: [u8; 3] = [0x38, 0xbd, 0xf8];
const RIBBON_DEEP: [u8; 3] = [0x25, 0x63, 0xeb];
const RIBBON_BACK: [u8; 3] = [0x1e, 0x3a, 0x8a];
const RIBBON_BACK_DEEP: [u8; 3] = [0x17, 0x25, 0x54];

/// The icon as RGBA rows, `side` pixels square. The design fills a centred
/// square of `side - 2 * margin` pixels. Each pixel averages `samples` by
/// `samples` points, which smooths the edges. With `template` (the macOS
/// menu bar) the frames and the ribbon are black on transparent.
pub fn rgba(side: usize, margin: usize, samples: usize, template: bool) -> Vec<u8> {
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
                    let color = color_at(at(x, sx), at(y, sy), template);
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

/// The colour at the point (`u`, `v`) of the grid, transparent outside the
/// rounded square. The template has only the frames in black and the ribbon
/// in half-transparent black, so the two stay apart in the menu bar.
fn color_at(u: f32, v: f32, template: bool) -> [u8; 4] {
    let opaque = |[r, g, b]: [u8; 3]| [r, g, b, 255];
    if !rounded_box(u, v, GRID, GRID, RADIUS) {
        return [0; 4];
    }
    let screen = screen_at(u, v);
    // The ribbon shows on the screens, and over the frames where it turns.
    let reach = HALF_WIDTH * SLANT[0];
    if (screen == Some(Part::Face) || (TWIST_START - reach..TWIST_END + reach).contains(&u))
        && let Some(color) = ribbon_at(u, v)
    {
        return if template {
            [0, 0, 0, 140]
        } else {
            opaque(color)
        };
    }
    match (screen, template) {
        (Some(Part::Frame), true) => [0, 0, 0, 255],
        (Some(Part::Frame), false) => opaque(FRAME_COLOR),
        (Some(Part::Face), false) => opaque(SCREEN),
        (_, true) => [0; 4],
        (None, false) => opaque(mix(BACK_TOP, BACK_BOTTOM, v / GRID)),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Frame,
    Face,
}

/// Which part of a screen the point is on, if any.
fn screen_at(u: f32, v: f32) -> Option<Part> {
    // Fold the right screen onto the left one.
    let u = if u > GRID / 2.0 { GRID - u } else { u };
    let along = (u - OUTER) / (INNER - OUTER);
    let top = OUTER_TOP + (INNER_TOP - OUTER_TOP) * along;
    let bottom = OUTER_BOTTOM + (INNER_BOTTOM - OUTER_BOTTOM) * along;
    let (x, y, width, height) = (u - OUTER, v - top, INNER - OUTER, bottom - top);
    if !rounded_box(x, y, width, height, CORNER) {
        None
    } else if rounded_box(
        x - FRAME,
        y - FRAME,
        width - 2.0 * FRAME,
        height - 2.0 * FRAME,
        CORNER - FRAME,
    ) {
        Some(Part::Face)
    } else {
        Some(Part::Frame)
    }
}

/// The ribbon's colour at the point, if the point is on it. The ribbon is a
/// band along a wave across both screens. At the point `s` of the wave its
/// width points along `(0, cos a, sin a)`, `a` the turn there, and depth lands
/// on the grid along [`SLANT`]. A point can lie on several parts of the
/// band where it turns; the one nearest the viewer shows.
fn ribbon_at(u: f32, v: f32) -> Option<[u8; 3]> {
    // Where `s` puts its width line on the grid, as an origin and a direction.
    // The wave crests over each screen and dips where it crosses between
    // them, a little higher on the right.
    let line = |s: f32| {
        let wave = (s - 17.0) * std::f32::consts::TAU / 13.0;
        let centre = 15.0 + 1.3 * wave.cos() - 0.06 * (s - GRID / 2.0);
        let turn = ((s - TWIST_START) / (TWIST_END - TWIST_START)).clamp(0.0, 1.0);
        let angle = turn * turn * (3.0 - 2.0 * turn) * std::f32::consts::PI;
        let (sin, cos) = angle.sin_cos();
        (centre, [sin * SLANT[0], cos + sin * SLANT[1]], sin, cos)
    };
    // Which side of the width line at `s` the point is on.
    let side = |s: f32| {
        let (centre, d, ..) = line(s);
        (u - s) * d[1] - (v - centre) * d[0]
    };
    // The width line reaches at most this far sideways, so only the `s`
    // this close to `u` can pass through the point. Away from the turn the
    // ribbon faces the viewer and its width lines are upright.
    let reach = HALF_WIDTH * SLANT[0];
    if !(TWIST_START - reach..=TWIST_END + reach).contains(&u) {
        let across = (v - line(u).0) / HALF_WIDTH;
        return (across.abs() <= 1.0).then(|| mix(RIBBON_LIGHT, RIBBON_DEEP, (1.0 + across) / 2.0));
    }
    // Near it, look for each `s` whose width line passes the point.
    const STEPS: usize = 48;
    let (start, span) = (u - reach - 0.01, 2.0 * reach + 0.02);
    let mut nearest: Option<(f32, f32, f32)> = None;
    let mut last = (start, side(start));
    for step in 1..=STEPS {
        let s = start + span * step as f32 / STEPS as f32;
        let here = (s, side(s));
        if (last.1 <= 0.0) != (here.1 <= 0.0) {
            let s = last.0 - last.1 * (here.0 - last.0) / (here.1 - last.1);
            let (centre, d, sin, cos) = line(s);
            let across = ((u - s) * d[0] + (v - centre) * d[1]) / (d[0] * d[0] + d[1] * d[1]);
            let across = across / HALF_WIDTH;
            let depth = across * sin;
            if across.abs() <= 1.0 && nearest.is_none_or(|(d, ..)| depth > d) {
                nearest = Some((depth, across, cos));
            }
        }
        last = here;
    }
    let (_, across, cos) = nearest?;
    // Light along the upper edge of the front, deeper along the lower one.
    let t = (1.0 - across * cos.signum()) / 2.0;
    let front = mix(RIBBON_LIGHT, RIBBON_DEEP, 1.0 - t);
    // The back shows dark just after the ribbon is edge-on, then lightens to
    // the front's colours, so both screens show the same blue.
    Some(if cos >= 0.0 {
        front
    } else {
        mix(mix(RIBBON_BACK, RIBBON_BACK_DEEP, t), front, cos.powi(4))
    })
}

/// Whether (`x`, `y`) lies in the box from the origin to (`width`,
/// `height`) with corners rounded to `radius`.
fn rounded_box(x: f32, y: f32, width: f32, height: f32, radius: f32) -> bool {
    let (dx, dy) = (
        x - x.clamp(radius, width - radius),
        y - y.clamp(radius, height - radius),
    );
    (0.0..=width).contains(&x)
        && (0.0..=height).contains(&y)
        && dx * dx + dy * dy <= radius * radius
}

fn mix(from: [u8; 3], to: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    std::array::from_fn(|i| {
        (f32::from(from[i]) + (f32::from(to[i]) - f32::from(from[i])) * t).round() as u8
    })
}

/// Puts the dot that marks a running file transfer on an icon from [`rgba`],
/// `side` pixels square: a filled circle at the lower right, in the ribbon's
/// light blue (black in a template), inside a ring that cuts the icon (the
/// background colour, transparent in a template) so it reads on any bar.
pub fn add_dot(pixels: &mut [u8], side: usize, template: bool) {
    const SAMPLES: usize = 4;
    let radius = side as f32 * 0.2;
    let ring = side as f32 * 0.08;
    let centre = side as f32 - radius - ring;
    let dot = if template {
        [0, 0, 0, 255]
    } else {
        let [r, g, b] = RIBBON_LIGHT;
        [r, g, b, 255]
    };
    let cut = if template {
        [0, 0, 0, 0]
    } else {
        let [r, g, b] = BACK_BOTTOM;
        [r, g, b, 255]
    };
    for y in 0..side {
        for x in 0..side {
            let (mut on_dot, mut on_ring) = (0usize, 0usize);
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let at = |p: usize, s: usize| p as f32 + (s as f32 + 0.5) / SAMPLES as f32;
                    let (dx, dy) = (at(x, sx) - centre, at(y, sy) - centre);
                    let d = (dx * dx + dy * dy).sqrt();
                    if d <= radius {
                        on_dot += 1;
                    } else if d <= radius + ring {
                        on_ring += 1;
                    }
                }
            }
            if on_dot + on_ring == 0 {
                continue;
            }
            let total = (SAMPLES * SAMPLES) as f32;
            let i = (y * side + x) * 4;
            let old: [u8; 4] = pixels[i..i + 4].try_into().expect("four channels");
            let weights = [
                (dot, on_dot as f32 / total),
                (cut, on_ring as f32 / total),
                (old, 1.0 - (on_dot + on_ring) as f32 / total),
            ];
            // Blend with premultiplied alpha.
            let alpha: f32 = weights.iter().map(|(c, w)| f32::from(c[3]) * w).sum();
            for channel in 0..3 {
                let sum: f32 = weights
                    .iter()
                    .map(|(c, w)| f32::from(c[channel]) * f32::from(c[3]) * w)
                    .sum();
                pixels[i + channel] = if alpha > 0.0 {
                    (sum / alpha).round() as u8
                } else {
                    0
                };
            }
            pixels[i + 3] = alpha.round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dot_sits_at_the_lower_right_and_leaves_the_rest() {
        let plain = rgba(32, 0, 4, false);
        let mut dotted = plain.clone();
        add_dot(&mut dotted, 32, false);
        let pixel = |p: &[u8], x: usize, y: usize| p[(y * 32 + x) * 4..][..4].to_vec();
        let [r, g, b] = RIBBON_LIGHT;
        assert_eq!(pixel(&dotted, 24, 24), [r, g, b, 255]);
        assert_eq!(pixel(&dotted, 8, 8), pixel(&plain, 8, 8));
        let mut template = rgba(32, 0, 4, true);
        add_dot(&mut template, 32, true);
        assert_eq!(pixel(&template, 24, 24), [0, 0, 0, 255]);
    }
}
