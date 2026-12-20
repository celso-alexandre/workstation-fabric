//! The PODs of PipeWire's stream negotiation: the few that a video client
//! builds, the format that it reads back, and the format of an audio stream. A POD is a size and a type,
//! both 32 bits, then a body in native byte order, padded to 8 bytes.

use std::ops::Range;

// Numbers from the SPA headers: utils/type.h, param/param.h, param/format.h,
// param/buffers.h, param/video/raw.h, buffer/buffer.h and buffer/meta.h.
const TYPE_ID: u32 = 3;
const TYPE_INT: u32 = 4;
const TYPE_RECTANGLE: u32 = 10;
const TYPE_FRACTION: u32 = 11;
const TYPE_ARRAY: u32 = 13;
const TYPE_OBJECT: u32 = 15;
const TYPE_CHOICE: u32 = 19;

const OBJECT_FORMAT: u32 = 0x40003;
const OBJECT_BUFFERS: u32 = 0x40004;
const OBJECT_META: u32 = 0x40005;

const PARAM_ENUM_FORMAT: u32 = 3;
pub const PARAM_FORMAT: u32 = 4;
const PARAM_BUFFERS: u32 = 5;
const PARAM_META: u32 = 6;

const CHOICE_RANGE: u32 = 1;
const CHOICE_ENUM: u32 = 3;
const CHOICE_FLAGS: u32 = 4;

const MEDIA_TYPE: u32 = 1;
const MEDIA_SUBTYPE: u32 = 2;
const VIDEO_FORMAT: u32 = 0x20001;
const VIDEO_SIZE: u32 = 0x20003;
const VIDEO_FRAMERATE: u32 = 0x20004;
const VIDEO_MAX_FRAMERATE: u32 = 0x20005;

const AUDIO_FORMAT: u32 = 0x10001;
const AUDIO_RATE: u32 = 0x10003;
const AUDIO_CHANNELS: u32 = 0x10004;
const AUDIO_POSITION: u32 = 0x10005;

const AUDIO: u32 = 1;
const VIDEO: u32 = 2;
const RAW: u32 = 1;
const RGBX: u32 = 7;
const BGRX: u32 = 8;
const RGBA: u32 = 11;
const BGRA: u32 = 12;
/// `SPA_AUDIO_FORMAT_F32`, native byte order (little endian on every target).
const F32: u32 = 0x11b;
const MONO: u32 = 2;
const FRONT_LEFT: u32 = 3;
const FRONT_RIGHT: u32 = 4;

pub const DATA_MEM_PTR: u32 = 1;
pub const DATA_MEM_FD: u32 = 2;
pub const META_HEADER: u32 = 1;
/// Size of `struct spa_meta_header`.
pub const HEADER_SIZE: u32 = 32;

/// Larger than any picture, smaller than what overflows an `int`.
const MAX_SIDE: u32 = 16_384;

/// The property `key` with one value of 32-bit words, or a choice of several.
struct Property<'a> {
    key: u32,
    kind: u32,
    choice: Option<u32>,
    values: &'a [&'a [u32]],
}

const fn one<'a>(key: u32, kind: u32, value: &'a [&'a [u32]]) -> Property<'a> {
    Property {
        key,
        kind,
        choice: None,
        values: value,
    }
}

const fn choice<'a>(key: u32, kind: u32, choice: u32, values: &'a [&'a [u32]]) -> Property<'a> {
    Property {
        key,
        kind,
        choice: Some(choice),
        values,
    }
}

/// Aligned to 8 bytes, as PipeWire expects.
fn object(kind: u32, id: u32, properties: &[Property<'_>]) -> Vec<u64> {
    let mut words = vec![0, TYPE_OBJECT, kind, id];
    for property in properties {
        let size = 4 * property.values[0].len() as u32;
        words.extend([property.key, 0]);
        if let Some(choice) = property.choice {
            let all = size * property.values.len() as u32;
            words.extend([16 + all, TYPE_CHOICE, choice, 0]);
        }
        words.extend([size, property.kind]);
        words.extend(property.values.iter().copied().flatten());
        if words.len() % 2 == 1 {
            words.push(0);
        }
    }
    words[0] = 4 * words.len() as u32 - 8;
    let pair = |pair: &[u32; 2]| {
        let mut bytes = [0; 8];
        bytes[..4].copy_from_slice(&pair[0].to_ne_bytes());
        bytes[4..].copy_from_slice(&pair[1].to_ne_bytes());
        u64::from_ne_bytes(bytes)
    };
    words.as_chunks::<2>().0.iter().map(pair).collect()
}

/// What is asked for: raw RGB with 32 bits per pixel, of exactly `size` or of
/// any, at most `refresh_mhz`. A frame comes whenever the picture changes.
pub fn format_offer(size: Option<(u32, u32)>, refresh_mhz: u32) -> Vec<u64> {
    let video = [VIDEO];
    let raw = [RAW];
    let (exact, default) = match size {
        Some((width, height)) => (true, [width, height]),
        None => (false, [1920, 1080]),
    };
    let sizes: [&[u32]; 3] = [&default, &[1, 1], &[MAX_SIDE, MAX_SIDE]];
    object(
        OBJECT_FORMAT,
        PARAM_ENUM_FORMAT,
        &[
            one(MEDIA_TYPE, TYPE_ID, &[&video]),
            one(MEDIA_SUBTYPE, TYPE_ID, &[&raw]),
            // The first one is the default, and an alternative once more.
            choice(
                VIDEO_FORMAT,
                TYPE_ID,
                CHOICE_ENUM,
                &[&[BGRX], &[BGRX], &[BGRA], &[RGBX], &[RGBA]],
            ),
            match exact {
                true => one(VIDEO_SIZE, TYPE_RECTANGLE, &sizes[..1]),
                false => choice(VIDEO_SIZE, TYPE_RECTANGLE, CHOICE_RANGE, &sizes),
            },
            one(VIDEO_FRAMERATE, TYPE_FRACTION, &[&[0, 1]]),
            choice(
                VIDEO_MAX_FRAMERATE,
                TYPE_FRACTION,
                CHOICE_RANGE,
                &[&[refresh_mhz, 1000], &[1, 1], &[refresh_mhz, 1000]],
            ),
        ],
    )
}

/// Audio of 32-bit floats, interleaved, at `rate`: mono, or front left and right.
/// One value each, so PipeWire converts to whatever the device takes.
pub fn audio_offer(rate: u32, channels: u32) -> Vec<u64> {
    let positions: &[u32] = match channels {
        1 => &[4, TYPE_ID, MONO],
        _ => &[4, TYPE_ID, FRONT_LEFT, FRONT_RIGHT],
    };
    object(
        OBJECT_FORMAT,
        PARAM_ENUM_FORMAT,
        &[
            one(MEDIA_TYPE, TYPE_ID, &[&[AUDIO]]),
            one(MEDIA_SUBTYPE, TYPE_ID, &[&[RAW]]),
            one(AUDIO_FORMAT, TYPE_ID, &[&[F32]]),
            one(AUDIO_RATE, TYPE_INT, &[&[rate]]),
            one(AUDIO_CHANNELS, TYPE_INT, &[&[channels]]),
            one(AUDIO_POSITION, TYPE_ARRAY, &[positions]),
        ],
    )
}

/// The buffers for `format`: shared memory, no DMA-BUF.
pub fn buffers(format: &Format) -> Vec<u64> {
    let stride = format.width * 4;
    let size = stride * format.height;
    let most = i32::MAX as u32;
    object(
        OBJECT_BUFFERS,
        PARAM_BUFFERS,
        &[
            choice(1, TYPE_INT, CHOICE_RANGE, &[&[4], &[2], &[8]]),
            one(2, TYPE_INT, &[&[1]]),
            choice(3, TYPE_INT, CHOICE_RANGE, &[&[size], &[size], &[most]]),
            choice(4, TYPE_INT, CHOICE_RANGE, &[&[stride], &[stride], &[most]]),
            choice(
                6,
                TYPE_INT,
                CHOICE_FLAGS,
                &[&[1 << DATA_MEM_PTR | 1 << DATA_MEM_FD]],
            ),
        ],
    )
}

/// Asks for `struct spa_meta_header` with every buffer.
pub fn header_meta() -> Vec<u64> {
    object(
        OBJECT_META,
        PARAM_META,
        &[
            one(1, TYPE_ID, &[&[META_HEADER]]),
            one(2, TYPE_INT, &[&[HEADER_SIZE]]),
        ],
    )
}

/// A negotiated format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub width: u32,
    pub height: u32,
    /// Blue is the first of the four bytes of a pixel, else red.
    pub blue_first: bool,
    /// The highest rate that the source named.
    pub refresh_mhz: Option<u32>,
}

/// Reads a format object. `None`: it is malformed or not one of those offered.
pub fn parse_format(pod: &[u8]) -> Option<Format> {
    let word = |at: usize| {
        let bytes = pod.get(at..at.checked_add(4)?)?;
        Some(u32::from_ne_bytes(bytes.try_into().ok()?))
    };
    let end = (word(0)? as usize).checked_add(8)?;
    if end > pod.len() || word(4)? != TYPE_OBJECT || word(8)? != OBJECT_FORMAT {
        return None;
    }
    let (mut size, mut pixels, mut refresh_mhz) = (None, None, None);
    let mut at = 16;
    while at < end {
        let (key, length, mut kind) = (word(at)?, word(at + 8)? as usize, word(at + 12)?);
        let mut value = at + 16;
        if value.checked_add(length)? > end {
            return None;
        }
        at = value + length.next_multiple_of(8);
        // A settled choice: its first value counts.
        if kind == TYPE_CHOICE {
            kind = word(value + 12)?;
            value += 16;
        }
        let pair = || Some((word(value)?, word(value + 4)?));
        match (key, kind) {
            (MEDIA_TYPE, TYPE_ID) if word(value)? != VIDEO => return None,
            (MEDIA_SUBTYPE, TYPE_ID) if word(value)? != RAW => return None,
            (VIDEO_FORMAT, TYPE_ID) => pixels = word(value),
            (VIDEO_SIZE, TYPE_RECTANGLE) => size = pair(),
            (VIDEO_MAX_FRAMERATE, TYPE_FRACTION) => {
                let (numerator, denominator) = pair()?;
                let millihertz = u64::from(numerator) * 1000;
                refresh_mhz = millihertz
                    .checked_div(denominator.into())
                    .and_then(|rate| u32::try_from(rate).ok())
                    .filter(|rate| *rate > 0);
            }
            _ => {}
        }
    }
    let (width, height) = size?;
    let side = 1..=MAX_SIDE;
    if !side.contains(&width) || !side.contains(&height) {
        return None;
    }
    Some(Format {
        width,
        height,
        blue_first: match pixels? {
            BGRX | BGRA => true,
            RGBX | RGBA => false,
            _ => return None,
        },
        refresh_mhz,
    })
}

/// `struct spa_chunk`: which part of a buffer is valid.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Chunk {
    pub offset: u32,
    pub size: u32,
    pub stride: i32,
    pub flags: i32,
}

/// `SPA_CHUNK_FLAG_CORRUPTED`
const CORRUPTED: i32 = 1;

impl Chunk {
    /// Where the picture is in a mapping of `mapped` bytes, and its stride.
    /// `None`: there is none, or not all of it is inside. Another process
    /// wrote this, so nothing is taken for granted.
    pub fn picture(&self, format: &Format, mapped: u32) -> Option<(Range<usize>, usize)> {
        let row = format.width as usize * 4;
        let stride = usize::try_from(self.stride).ok()?;
        let needed = stride
            .checked_mul(format.height as usize - 1)?
            .checked_add(row)?;
        let start = self.offset as usize;
        let end = start.checked_add(needed)?;
        let usable = self.flags & CORRUPTED == 0
            && stride >= row
            && needed <= self.size as usize
            && end <= mapped as usize;
        usable.then_some((start..end, stride))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Written by the builder of the SPA headers (1.6.2, spa/pod/builder.h)
    // from the same values.
    const START: [u32; 12] = [0xd8, 15, 0x40003, 3, 1, 0, 4, 3, 2, 0, 2, 0];
    const PIXELS: [u32; 18] = [
        4, 3, 1, 0, 0x20001, 0, 0x24, 19, 3, 0, 4, 3, 8, 8, 12, 7, 11, 0,
    ];
    const RATES: [u32; 20] = [
        0x20004, 0, 8, 11, 0, 1, 0x20005, 0, 0x28, 19, 1, 0, 8, 11, 59_951, 1000, 1, 1, 59_951,
        1000,
    ];
    /// `SPA_PARAM_Format`: RGBA, 1920x1080, at most 60000/1001 Hz.
    const SETTLED: [u32; 40] = [
        0x98, 15, 0x40003, 4, 1, 0, 4, 3, 2, 0, 2, 0, 4, 3, 1, 0, 0x20001, 0, 4, 3, 11, 0, 0x20003,
        0, 8, 10, 1920, 1080, 0x20004, 0, 8, 11, 0, 1, 0x20005, 0, 8, 11, 60_000, 1001,
    ];

    fn words(pod: &[u64]) -> Vec<u32> {
        let halves = pod.iter().flat_map(|word| {
            let bytes = word.to_ne_bytes();
            [0, 4].map(|at| u32::from_ne_bytes(std::array::from_fn(|i| bytes[at + i])))
        });
        halves.collect()
    }

    fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_ne_bytes()).collect()
    }

    #[test]
    fn offers_are_those_of_the_c_builder() {
        let size = [0x20003, 0, 8, 10, 2560, 1440];
        let exact = [&START[..], &PIXELS, &size, &RATES].concat();
        assert_eq!(words(&format_offer(Some((2560, 1440)), 59_951)), exact);
        let sizes = [
            0x20003, 0, 0x28, 19, 1, 0, 8, 10, 1920, 1080, 1, 1, 16_384, 16_384,
        ];
        let mut any = [&START[..], &PIXELS, &sizes, &RATES].concat();
        any[0] = 0xf8;
        assert_eq!(words(&format_offer(None, 59_951)), any);

        let format = Format {
            width: 2560,
            height: 1440,
            blue_first: true,
            refresh_mhz: None,
        };
        let most = i32::MAX as u32;
        #[rustfmt::skip]
        assert_eq!(words(&buffers(&format)), [
            0xd8, 15, 0x40004, 5,
            1, 0, 0x1c, 19, 1, 0, 4, 4, 4, 2, 8, 0,
            2, 0, 4, 4, 1, 0,
            3, 0, 0x1c, 19, 1, 0, 4, 4, 14_745_600, 14_745_600, most, 0,
            4, 0, 0x1c, 19, 1, 0, 4, 4, 10_240, 10_240, most, 0,
            6, 0, 0x14, 19, 4, 0, 4, 4, 6, 0,
        ]);
        let meta = [0x38, 15, 0x40005, 6, 1, 0, 4, 3, 1, 0, 2, 0, 4, 4, 32, 0];
        assert_eq!(words(&header_meta()), meta);
    }

    /// `spa_format_audio_raw_build` of the same headers, for F32 at 48 kHz.
    #[test]
    fn audio_offers_are_those_of_the_c_builder() {
        let start = [
            0xa0, 15, 0x40003, 3, 1, 0, 4, 3, 1, 0, 2, 0, 4, 3, 1, 0, 0x10001, 0, 4, 3, 0x11b, 0,
            0x10003, 0, 4, 4, 48_000, 0, 0x10004, 0, 4, 4,
        ];
        let stereo = [2, 0, 0x10005, 0, 0x10, 13, 4, 3, 3, 4];
        assert_eq!(
            words(&audio_offer(48_000, 2)),
            [&start[..], &stereo].concat()
        );
        let mono = [1, 0, 0x10005, 0, 0xc, 13, 4, 3, 2, 0];
        assert_eq!(words(&audio_offer(48_000, 1)), [&start[..], &mono].concat());
    }

    #[test]
    fn a_settled_format_is_read() {
        let settled = Format {
            width: 1920,
            height: 1080,
            blue_first: false,
            refresh_mhz: Some(59_940),
        };
        assert_eq!(parse_format(&bytes(&SETTLED)), Some(settled));
        // The first value of a choice is the one that was settled on.
        let offer = bytes(&words(&format_offer(Some((2560, 1440)), 59_951)));
        let first = Format {
            width: 2560,
            height: 1440,
            blue_first: true,
            refresh_mhz: Some(59_951),
        };
        assert_eq!(parse_format(&offer), Some(first));
    }

    #[test]
    fn other_formats_and_damaged_ones_are_refused() {
        let with = |at: usize, value| {
            let mut words = SETTLED;
            words[at] = value;
            parse_format(&bytes(&words))
        };
        for (at, value) in [
            (1, 14),           // no object
            (2, 0x40004),      // no format
            (8, 1),            // audio
            (14, 0x20001),     // H.264
            (20, 15),          // 24 bits per pixel
            (26, 0),           // no width
            (27, 16_385),      // too high
            (0, 0xa0),         // longer than the data
            (36, 0xffff_fff0), // a value beyond the end
            (24, 0),           // the next property begins inside the size
        ] {
            assert_eq!(with(at, value), None, "word {at} = {value:#x}");
        }
        assert_eq!(with(39, 0).unwrap().refresh_mhz, None, "x/0 Hz");
        let whole = bytes(&SETTLED);
        for length in 0..whole.len() {
            assert_eq!(parse_format(&whole[..length]), None, "{length} bytes");
        }
    }

    #[test]
    fn only_a_picture_inside_the_mapping_is_read() {
        let format = Format {
            width: 4,
            height: 3,
            blue_first: true,
            refresh_mhz: None,
        };
        let good = Chunk {
            offset: 8,
            size: 20 * 2 + 16,
            stride: 20,
            flags: 0,
        };
        assert_eq!(good.picture(&format, 64), Some((8..64, 20)));
        assert_eq!(good.picture(&format, 63), None);
        for bad in [
            Chunk { offset: 9, ..good },
            Chunk {
                offset: u32::MAX,
                ..good
            },
            Chunk { size: 0, ..good },
            Chunk { size: 55, ..good },
            Chunk { stride: 15, ..good },
            Chunk {
                stride: -20,
                ..good
            },
            Chunk {
                stride: i32::MAX,
                ..good
            },
            Chunk { flags: 1, ..good },
        ] {
            assert_eq!(bad.picture(&format, 64), None, "{bad:?}");
        }
    }
}
