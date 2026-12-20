//! Encoded video as the decoders of peers expect it: Annex B, a start code in
//! front of every NAL unit and the parameter sets in front of every keyframe.
//!
//! Some encoders write the format of MP4 files instead: a length in front of
//! every unit, and the parameter sets kept apart. Some decoders want that
//! format too.

use wsf_core::video::Codec;
use wsf_core::{Error, Result};

const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// The most units one access unit may hold: a delimiter, parameter sets, SEI
/// and slices. One slice per row of 16 pixels at 8192 rows is 512.
pub const MAX_UNITS: usize = 1024;
/// The most parameter sets one access unit may bring. Encoders write one of
/// each kind.
pub const MAX_SETS: usize = 16;
/// The largest parameter set. Those of the encoders here have well under
/// 100 bytes; scaling lists for every block size stay under 2 KiB.
pub const MAX_SET_LEN: usize = 4096;

/// One access unit: `parameter_sets` (none but for a keyframe), then the units
/// in `data`, each behind its big-endian length of `length_size` bytes.
pub fn annex_b(parameter_sets: &[&[u8]], data: &[u8], length_size: usize) -> Result<Vec<u8>> {
    let malformed = |what: &str| Error::Video(format!("encoded frame with {what}"));
    if !(1..=4).contains(&length_size) {
        return Err(malformed("an unknown length of lengths"));
    }
    if data.is_empty() {
        return Err(malformed("no data"));
    }
    let sets = parameter_sets
        .iter()
        .map(|set| set.len() + 4)
        .sum::<usize>();
    // With lengths of 4 bytes the rest keeps its size.
    let mut unit = Vec::with_capacity(sets + data.len());
    for set in parameter_sets {
        unit.extend_from_slice(&START_CODE);
        unit.extend_from_slice(set);
    }
    let mut rest = data;
    while !rest.is_empty() {
        let (nal, after) = rest
            .split_at_checked(length_size)
            .and_then(|(length, after)| {
                let length = length.iter().fold(0, |n, byte| n << 8 | usize::from(*byte));
                after.split_at_checked(length)
            })
            .filter(|(nal, _)| !nal.is_empty())
            .ok_or_else(|| malformed("a wrong length"))?;
        unit.extend_from_slice(&START_CODE);
        unit.extend_from_slice(nal);
        rest = after;
    }
    Ok(unit)
}

/// Whether an access unit in Annex B has its parameter sets in front of the
/// picture.
pub fn has_parameter_sets(unit: &[u8], codec: Codec) -> bool {
    let starts = unit.windows(4).filter(|w| w[..3] == [0, 0, 1]);
    // The sequence and the picture parameter set, and the types of slices.
    let (kind, sets, slices): (fn(u8) -> u8, _, _) = match codec {
        Codec::H264 => (|nal| nal & 31, [7, 8], 1..=5),
        Codec::Hevc => (|nal| nal >> 1 & 63, [33, 34], 0..=31),
        Codec::Av1 | Codec::Synthetic => return false,
    };
    let kinds = starts.map(|start| kind(start[3]));
    let before: Vec<u8> = kinds.take_while(|kind| !slices.contains(kind)).collect();
    sets.iter().all(|set| before.contains(set))
}

/// An access unit in the format of MP4 files: what [`annex_b`] takes with
/// lengths of 4 bytes.
#[derive(Debug, PartialEq, Eq)]
pub struct Split<'a> {
    /// In the order of the stream; none, or every kind the codec needs.
    pub parameter_sets: Vec<&'a [u8]>,
    /// The other units, each behind its big-endian length of 4 bytes.
    pub data: Vec<u8>,
    /// Whether it holds a slice that needs no earlier picture: an IDR slice
    /// of H.264, an IRAP slice of HEVC.
    pub keyframe: bool,
}

impl Split<'_> {
    /// Whether it brings parameter sets other than those `in_use`: a new
    /// format of the stream.
    pub fn new_format(&self, in_use: &[Vec<u8>]) -> bool {
        !self.parameter_sets.is_empty() && !self.parameter_sets.iter().eq(in_use)
    }
}

/// Splits an access unit in Annex B, which comes from a peer, into its
/// parameter sets and the rest. The inverse of [`annex_b`].
pub fn split(unit: &[u8], codec: Codec) -> Result<Split<'_>> {
    let malformed = |what: &str| Error::Video(format!("encoded frame with {what}"));
    // The type of a unit from its first byte, the types of the parameter
    // sets (sequence and picture, and for HEVC video), and those of slices
    // that need no earlier picture.
    let (kind, needed, intra): (fn(u8) -> u8, &[u8], _) = match codec {
        Codec::H264 => (|nal| nal & 31, &[7, 8], 5..=5),
        Codec::Hevc => (|nal| nal >> 1 & 63, &[32, 33, 34], 16..=23),
        Codec::Av1 | Codec::Synthetic => return Err(malformed("a codec without NAL units")),
    };
    // Zero bytes may come before the first start code.
    let first = unit.iter().position(|&byte| byte != 0);
    let first = first.filter(|&at| at >= 2 && unit[at] == 1);
    let first = first.ok_or_else(|| malformed("no start code in front"))?;
    let mut rest = &unit[first + 1..];
    let mut split = Split {
        parameter_sets: Vec::new(),
        data: Vec::with_capacity(unit.len()),
        keyframe: false,
    };
    let mut kinds = Vec::new();
    for count in 1.. {
        let next = rest.windows(3).position(|bytes| bytes == [0, 0, 1]);
        let (nal, after) = match next {
            Some(at) => (&rest[..at], Some(&rest[at + 3..])),
            None => (rest, None),
        };
        // No unit ends in a zero byte; those before a start code belong to it.
        let end = nal
            .iter()
            .rposition(|&byte| byte != 0)
            .map_or(0, |at| at + 1);
        let nal = &nal[..end];
        if nal.is_empty() {
            return Err(malformed("an empty unit"));
        }
        if count > MAX_UNITS {
            return Err(malformed(&format!("more than {MAX_UNITS} units")));
        }
        // Three zero bytes, or two and a 2, never occur inside a unit.
        if nal
            .windows(3)
            .any(|bytes| bytes[..2] == [0, 0] && bytes[2] <= 2)
        {
            return Err(malformed("a unit with a forbidden byte sequence"));
        }
        let unit_kind = kind(nal[0]);
        if needed.contains(&unit_kind) {
            if nal.len() > MAX_SET_LEN || split.parameter_sets.len() == MAX_SETS {
                return Err(malformed("parameter sets beyond the limits"));
            }
            // A second one of a kind could describe another picture size
            // than the one checked before decoding.
            if kinds.contains(&unit_kind) {
                return Err(malformed("two parameter sets of one kind"));
            }
            kinds.push(unit_kind);
            split.parameter_sets.push(nal);
        } else {
            split.keyframe |= intra.contains(&unit_kind);
            // Below 2^32: frames have at most 16 MiB.
            let len = u32::try_from(nal.len()).map_err(|_| malformed("a unit over 4 GiB"))?;
            split.data.extend_from_slice(&len.to_be_bytes());
            split.data.extend_from_slice(nal);
        }
        match after {
            Some(after) => rest = after,
            None => break,
        }
    }
    if split.data.is_empty() {
        return Err(malformed("parameter sets only"));
    }
    if !kinds.is_empty() && !needed.iter().all(|kind| kinds.contains(kind)) {
        return Err(malformed("some of the parameter sets"));
    }
    Ok(split)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_become_start_codes() {
        let units = annex_b(&[], &[0, 0, 0, 2, 0x41, 7, 0, 0, 0, 1, 9], 4).unwrap();
        assert_eq!(units, [0, 0, 0, 1, 0x41, 7, 0, 0, 0, 1, 9]);
        // A keyframe, with lengths of 2 bytes and a unit longer than 255.
        let mut data = vec![1, 4];
        data.extend([0x65; 260]);
        let units = annex_b(&[&[0x67, 1], &[0x68]], &data, 2).unwrap();
        let (sets, slice) = units.split_at(11);
        assert_eq!(sets, [0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68]);
        assert_eq!(slice[..4], [0, 0, 0, 1]);
        assert_eq!(slice[4..], [0x65; 260]);
    }

    #[test]
    fn keyframes_without_parameter_sets_are_noticed() {
        // Delimiter, sequence and picture parameter sets, slice.
        let h264 = [&[9, 16][..], &[0x67, 100], &[0x68, 1], &[0x65, 0xb8]];
        let hevc: [&[u8]; 4] = [&[0x46, 1], &[0x42, 1], &[0x44, 1], &[0x26, 1]];
        for (codec, units) in [(Codec::H264, h264), (Codec::Hevc, hevc)] {
            let unit = |units: &[&[u8]]| units.join(&START_CODE[..]);
            let whole = [&START_CODE[..], &unit(&units)].concat();
            assert!(has_parameter_sets(&whole, codec), "{codec:?}");
            let bare = [&START_CODE[..], &unit(&[units[0], units[3]])].concat();
            assert!(!has_parameter_sets(&bare, codec), "{codec:?}");
            let half = [&START_CODE[..], &unit(&[units[1], units[3]])].concat();
            assert!(!has_parameter_sets(&half, codec), "{codec:?}");
            let late = [&START_CODE[..], &unit(&[units[3], units[1]])].concat();
            assert!(!has_parameter_sets(&late, codec), "{codec:?}");
        }
    }

    type Units = Vec<&'static [u8]>;

    /// Of each codec its parameter sets, and a delimiter, SEI and two slices.
    fn access_units() -> [(Codec, Units, Units); 2] {
        [
            (
                Codec::H264,
                vec![&[0x67, 100, 0, 31], &[0x68, 0xee, 0x3c, 0x80]],
                vec![&[9, 16], &[6, 5, 1], &[0x65, 0x88, 0, 0, 3, 1], &[0x65, 7]],
            ),
            (
                Codec::Hevc,
                vec![&[0x40, 1, 12], &[0x42, 1, 1], &[0x44, 1, 0xc1]],
                vec![
                    &[0x46, 1, 0x50],
                    &[0x4e, 1, 5],
                    &[0x26, 1, 0xaf],
                    &[0x26, 1, 9],
                ],
            ),
        ]
    }

    fn lengths(units: &[&[u8]]) -> Vec<u8> {
        let length = |unit: &&[u8]| (unit.len() as u32).to_be_bytes();
        units
            .iter()
            .flat_map(|u| [&length(u)[..], u].concat())
            .collect()
    }

    #[test]
    fn annex_b_splits_back_into_sets_and_lengths() {
        for (codec, sets, others) in access_units() {
            let data = lengths(&others);
            let unit = annex_b(&sets, &data, 4).unwrap();
            let split = split(&unit, codec).unwrap();
            assert_eq!(split.parameter_sets, sets, "{codec:?}");
            assert_eq!(split.data, data, "{codec:?}");
            // Without parameter sets, short start codes and zero bytes before
            // and between units, which belong to no unit.
            let short = [&[0, 0, 0, 0, 1][..], others[0], &[0, 0, 1], others[2]].concat();
            let short = [short, vec![0, 0, 0, 1], others[3].to_vec(), vec![0, 0]].concat();
            let split = super::split(&short, codec).unwrap();
            assert!(split.parameter_sets.is_empty(), "{codec:?}");
            assert_eq!(split.data, lengths(&[others[0], others[2], others[3]]));
        }
    }

    /// Only a frame with an IDR slice (H.264, type 5) or an IRAP slice (HEVC,
    /// types 16 to 23) may start a decoder.
    #[test]
    fn keyframes_are_told_by_their_slices() {
        let frame = |units: &[&[u8]]| [&[][..], &units.join(&START_CODE[..])].join(&START_CODE[..]);
        let keyframe = |codec, units: &[&[u8]]| split(&frame(units), codec).unwrap().keyframe;
        assert!(keyframe(Codec::H264, &[&[0x67, 1], &[0x68, 1], &[0x65, 1]]));
        assert!(!keyframe(
            Codec::H264,
            &[&[0x67, 1], &[0x68, 1], &[0x41, 1]]
        ));
        // IDR_W_RADL (19) and CRA (21), against TRAIL_R (1).
        assert!(keyframe(Codec::Hevc, &[&[0x26, 1, 1]]));
        assert!(keyframe(Codec::Hevc, &[&[0x2a, 1, 1]]));
        assert!(!keyframe(Codec::Hevc, &[&[0x02, 1, 1]]));
    }

    #[test]
    fn a_new_format_is_one_with_other_parameter_sets() {
        let [(codec, sets, others), _] = access_units();
        let keyframe = annex_b(&sets, &lengths(&others), 4).unwrap();
        let split = split(&keyframe, codec).unwrap();
        let in_use: Vec<Vec<u8>> = sets.iter().map(|set| set.to_vec()).collect();
        assert!(!split.new_format(&in_use));
        assert!(split.new_format(&[]));
        let mut other = in_use.clone();
        other[1].push(0x80);
        assert!(split.new_format(&other));
        // A frame without parameter sets keeps the format.
        let frame = annex_b(&[], &lengths(&others), 4).unwrap();
        assert!(!super::split(&frame, codec).unwrap().new_format(&other));
    }

    #[test]
    fn malformed_access_units_are_errors() {
        let sps: &[u8] = &[0x67, 100];
        let pps: &[u8] = &[0x68, 1];
        let slice: &[u8] = &[0x65, 1];
        let big = [&[0x67][..], &[1; MAX_SET_LEN]].concat();
        let many_units = slice.repeat(MAX_UNITS + 1);
        let many_sets = [sps, pps].repeat(MAX_SETS / 2 + 1);
        let start = |units: &[&[u8]]| [&[][..], &units.join(&START_CODE[..])].join(&START_CODE[..]);
        let cases: [(Vec<u8>, &str); 14] = [
            // A second size: checked would be the first, decoded the second.
            (
                start(&[sps, &[0x67, 77], pps, slice]),
                "two sequence parameter sets",
            ),
            (
                start(&[sps, pps, &[0x65, 0, 0, 2, 7]]),
                "00 00 02 inside a unit",
            ),
            (
                start(&[sps, pps, &[0x65, 0, 0, 0, 7]]),
                "00 00 00 inside a unit",
            ),
            (vec![], "nothing"),
            (slice.to_vec(), "no start code"),
            ([&[0, 1], slice].concat(), "a short start code"),
            (
                [&[1, 0, 0, 1], slice].concat(),
                "a byte before the start code",
            ),
            (start(&[slice, &[], slice]), "an empty unit"),
            (
                [start(&[slice]), vec![0, 0, 1]].concat(),
                "a start code at the end",
            ),
            (start(&[sps, pps]), "parameter sets only"),
            (start(&[sps, slice]), "a sequence parameter set alone"),
            (start(&[&big, pps, slice]), "a parameter set too large"),
            (
                start(&many_units.chunks(2).collect::<Vec<_>>()),
                "too many units",
            ),
            (
                start(&[many_sets, vec![slice]].concat()),
                "too many parameter sets",
            ),
        ];
        for (unit, what) in &cases {
            assert!(split(unit, Codec::H264).is_err(), "{what}");
        }
        let fine = start(&[sps, pps, slice]);
        assert!(split(&fine, Codec::H264).is_ok());
        assert!(split(&fine, Codec::Av1).is_err());
        // The video parameter set is missing.
        let hevc = start(&[&[0x42, 1], &[0x44, 1], &[0x26, 1]]);
        assert!(split(&hevc, Codec::Hevc).is_err());
    }

    /// SplitMix64.
    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: usize) -> usize {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let n = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let n = (n ^ (n >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((n ^ (n >> 31)) % limit as u64) as usize
        }
    }

    /// Random bytes, cut units and altered ones from a peer: never a panic,
    /// and what passes keeps the limits and splits into whole units.
    #[test]
    fn damaged_access_units_never_panic() {
        let mut random = Random(1);
        let mut passed = 0;
        for (codec, sets, others) in access_units() {
            let whole = annex_b(&sets, &lengths(&others), 4).unwrap();
            for round in 0..3000 {
                let mut unit = match round % 3 {
                    0 => (0..random.below(64))
                        .map(|_| random.below(4) as u8)
                        .collect(),
                    1 => whole[..random.below(whole.len() + 1)].to_vec(),
                    _ => whole.clone(),
                };
                for _ in 0..random.below(4) {
                    if unit.is_empty() {
                        break;
                    }
                    let at = random.below(unit.len());
                    match random.below(3) {
                        0 => unit[at] = random.below(256) as u8,
                        1 => {
                            unit.remove(at);
                        }
                        _ => [1, 0, 0].into_iter().for_each(|byte| unit.insert(at, byte)),
                    }
                }
                let Ok(split) = split(&unit, codec) else {
                    continue;
                };
                passed += 1;
                assert!(split.parameter_sets.len() <= MAX_SETS);
                assert!(
                    split
                        .parameter_sets
                        .iter()
                        .all(|set| set.len() <= MAX_SET_LEN)
                );
                assert!(split.parameter_sets.iter().all(|set| !set.is_empty()));
                assert!(annex_b(&split.parameter_sets, &split.data, 4).is_ok());
            }
        }
        // Some of the altered ones still pass.
        assert!(passed > 100, "{passed}");
    }

    #[test]
    fn wrong_lengths_are_errors() {
        for (data, length_size) in [
            (&[][..], 4),
            (&[0, 0, 0][..], 4),
            (&[0, 0, 0, 3, 1, 2][..], 4),
            (&[0, 0, 0, 0][..], 4),
            (&[0, 0, 0, 1, 5, 0][..], 4),
            (&[0xff, 0xff, 0xff, 0xff, 1][..], 4),
            (&[1, 5][..], 0),
            (&[0, 0, 0, 0, 1, 5][..], 5),
        ] {
            assert!(annex_b(&[], data, length_size).is_err(), "{data:?}");
        }
    }
}
