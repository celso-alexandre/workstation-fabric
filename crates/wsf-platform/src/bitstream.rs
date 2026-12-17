//! Encoded video as the decoders of peers expect it: Annex B, a start code in
//! front of every NAL unit and the parameter sets in front of every keyframe.
//!
//! Some encoders write the format of MP4 files instead: a length in front of
//! every unit, and the parameter sets kept apart.

use wsf_core::video::Codec;
use wsf_core::{Error, Result};

const START_CODE: [u8; 4] = [0, 0, 0, 1];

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
