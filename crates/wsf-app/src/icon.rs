//! The app icon, drawn in code: two screens that lean toward each other like
//! the pages of an open book, joined by one ribbon that turns over between
//! them, on a dark rounded square. Coordinates are units of a 32 by 32 grid.
//! `examples/icons.rs` writes the PNGs the installers use
//! (`icons/README.md`). The tray has a simpler drawing of its own ([`tray`]).

/// Sides of the design grid.
const GRID: f32 = 32.0;
/// Corner radius of the rounded square.
const RADIUS: f32 = 7.0;

/// The left screen of a drawing `side` wide; the right one is its mirror
/// image. Its outer side is taller than its inner side, so the two seem to
/// turn toward each other.
struct Screen {
    side: f32,
    outer: f32,
    inner: f32,
    outer_top: f32,
    inner_top: f32,
    /// Width of the frame, and the radius of the corners.
    frame: f32,
    corner: f32,
}

const SCREENS: Screen = Screen {
    side: GRID,
    outer: 3.0,
    inner: 15.1,
    outer_top: 8.8,
    inner_top: 11.0,
    frame: 1.0,
    corner: 1.6,
};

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
/// The tray's: a frame that shows on a light taskbar too, the ribbon where it
/// turns, and the dot, which must not look like a part of the ribbon.
const TRAY_FRAME: [u8; 3] = [0xa3, 0xb3, 0xc9];
const RIBBON_TURN: [u8; 3] = [0x1d, 0x4e, 0xd8];
const TRAY_DOT: [u8; 3] = [0x16, 0xa3, 0x4a];

/// The app icon as RGBA rows, `side` pixels square. The design fills a
/// centred square of `side - 2 * margin` pixels.
pub fn rgba(side: usize, margin: usize) -> Vec<u8> {
    let scale = GRID / side.saturating_sub(2 * margin).max(1) as f32;
    let margin = margin as f32;
    draw(side, |x, y| {
        color_at((x - margin) * scale, (y - margin) * scale, false)
    })
}

/// The template of the macOS menu bar: the frames and the ribbon in black on
/// transparent; with `dot` the mark of a running file transfer.
pub fn menu_bar(side: usize, dot: bool) -> Vec<u8> {
    let size = side as f32;
    let (radius, ring) = (size * 0.2, size * 0.08);
    let mark = Dot {
        centre: size - radius - ring,
        radius,
        ring,
    };
    draw(side, |x, y| match mark.at(x, y).filter(|_| dot) {
        Some(true) => [0, 0, 0, 255],
        Some(false) => [0; 4],
        None => color_at(x * GRID / size, y * GRID / size, true),
    })
}

/// Draws `side` by `side` pixels as RGBA rows from the colours at points in
/// pixels. Each pixel averages 4 by 4 points, which smooths the edges.
fn draw(side: usize, color_at: impl Fn(f32, f32) -> [u8; 4]) -> Vec<u8> {
    const SAMPLES: usize = 4;
    let mut pixels = Vec::with_capacity(side * side * 4);
    for y in 0..side {
        for x in 0..side {
            // Premultiplied colour and alpha, summed over the samples.
            let mut sum = [0f32; 4];
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let at = |p: usize, s: usize| p as f32 + (s as f32 + 0.5) / SAMPLES as f32;
                    let color = color_at(at(x, sx), at(y, sy));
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
                    (alpha / (SAMPLES * SAMPLES) as f32).round() as u8,
                ]);
            }
        }
    }
    pixels
}

/// The mark of a running file transfer: a filled circle at the lower right
/// inside a ring that is cut out, so it reads on any bar.
struct Dot {
    centre: f32,
    radius: f32,
    ring: f32,
}

impl Dot {
    /// `true` on the circle, `false` on the ring.
    fn at(&self, x: f32, y: f32) -> Option<bool> {
        let d = (x - self.centre).hypot(y - self.centre);
        (d <= self.radius + self.ring).then_some(d <= self.radius)
    }
}

/// The tray icon, `side` pixels square: the screens and the ribbon without
/// the rounded square, as large as fits; with `dot` the mark of a running file
/// transfer. In the app icon the screens are 7 pixels tall when it is 16
/// pixels wide, here 14. Frames, gap and upright edges are whole pixels, the
/// frames light and the screens dark, so one of them stands out on any
/// taskbar. The ribbon only narrows where the app icon's turns over.
pub fn tray(side: usize, dot: bool) -> Vec<u8> {
    let size = side as f32;
    // A 16th of the icon, and the same in whole pixels.
    let unit = size / 16.0;
    let line = unit.round().max(1.0);
    let screens = Screen {
        side: size,
        outer: 0.0,
        inner: size / 2.0 - line,
        outer_top: line,
        inner_top: (3.0 * unit).round(),
        frame: line,
        corner: 1.2 * unit,
    };
    let radius = (3.2 * unit).round();
    let mark = Dot {
        centre: size - radius,
        radius,
        ring: line,
    };
    draw(side, |x, y| {
        match mark.at(x, y).filter(|_| dot) {
            Some(true) => return opaque(TRAY_DOT),
            Some(false) => return [0; 4],
            None => {}
        }
        let part = screens.at(x, y);
        // From the middle, in units: the ribbon crests over each screen, dips
        // and narrows between them, a little higher on the right.
        let u = (x - size / 2.0) / unit;
        let centre = size / 2.0 + unit * (0.9 * (u * std::f32::consts::TAU / 7.0).cos() - 0.09 * u);
        let away = (u.abs() / 2.56).min(1.0);
        let half = 2.1 * unit * (0.45 + 0.55 * away * away * (3.0 - 2.0 * away));
        let across = (y - centre) / half;
        let between = (x - size / 2.0).abs() <= 2.0 * line;
        if across.abs() <= 1.0 && (between || part == Some(Part::Face)) {
            let front = mix(RIBBON_LIGHT, RIBBON_DEEP, (1.0 + across) / 2.0);
            return opaque(mix(front, RIBBON_TURN, 0.6 * (1.0 - away)));
        }
        match part {
            Some(Part::Frame) => opaque(TRAY_FRAME),
            Some(Part::Face) => opaque(SCREEN),
            None => [0; 4],
        }
    })
}

fn opaque([r, g, b]: [u8; 3]) -> [u8; 4] {
    [r, g, b, 255]
}

/// The colour at the point (`u`, `v`) of the grid, transparent outside the
/// rounded square. The template has only the frames in black and the ribbon
/// in half-transparent black, so the two stay apart in the menu bar.
fn color_at(u: f32, v: f32, template: bool) -> [u8; 4] {
    if !rounded_box(u, v, GRID, GRID, RADIUS) {
        return [0; 4];
    }
    let screen = SCREENS.at(u, v);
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

impl Screen {
    /// Which part of a screen the point is on, if any.
    fn at(&self, x: f32, y: f32) -> Option<Part> {
        // Fold the right screen onto the left one.
        let x = x.min(self.side - x);
        let width = self.inner - self.outer;
        let along = (x - self.outer) / width;
        let top = self.outer_top + (self.inner_top - self.outer_top) * along;
        let height = self.side - 2.0 * top;
        let (x, y, frame) = (x - self.outer, y - top, self.frame);
        if !rounded_box(x, y, width, height, self.corner) {
            None
        } else if rounded_box(
            x - frame,
            y - frame,
            width - 2.0 * frame,
            height - 2.0 * frame,
            (self.corner - frame).max(0.0),
        ) {
            Some(Part::Face)
        } else {
            Some(Part::Frame)
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows of an icon in which a pixel stands out from a taskbar this grey.
    fn rows_that_show(icon: &[u8], side: usize, bar: f32) -> usize {
        let shows = |p: &[u8]| {
            let grey = f32::from(p[0]) * 0.3 + f32::from(p[1]) * 0.59 + f32::from(p[2]) * 0.11;
            (grey - bar).abs() * f32::from(p[3]) / 255.0 > 60.0
        };
        icon.chunks(side * 4)
            .filter(|row| row.chunks(4).any(shows))
            .count()
    }

    /// The app icon shrunk to the 16 pixels of a tray showed 7 rows of its
    /// screens on a dark taskbar.
    #[test]
    fn the_tray_icon_fills_its_height_on_a_light_and_a_dark_taskbar() {
        for side in [16, 20, 24, 28, 32, 40] {
            let icon = tray(side, false);
            assert_eq!(icon.len(), side * side * 4);
            for bar in [28.0, 238.0] {
                let rows = rows_that_show(&icon, side, bar);
                assert!(rows * 4 >= side * 3, "{rows} of {side} on {bar}");
            }
        }
    }

    #[test]
    fn the_dot_sits_at_the_lower_right_and_leaves_the_rest() {
        let pixel = |p: &[u8], x: usize, y: usize| p[(y * 16 + x) * 4..][..4].to_vec();
        let (plain, dotted) = (tray(16, false), tray(16, true));
        assert_eq!(pixel(&dotted, 12, 12), opaque(TRAY_DOT));
        // Cut out around the dot, so it stays apart from the ribbon.
        assert_eq!(pixel(&dotted, 12, 9)[3], 0);
        assert_eq!(pixel(&dotted, 4, 4), pixel(&plain, 4, 4));
        assert_eq!(pixel(&menu_bar(16, true), 11, 11), [0, 0, 0, 255]);
    }
}
