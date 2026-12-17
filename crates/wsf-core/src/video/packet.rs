//! Media datagrams: headers, validation, splitting and Reed-Solomon parity.

use std::collections::BTreeMap;

use reed_solomon_simd::{ReedSolomonDecoder, ReedSolomonEncoder};
use serde::{Deserialize, Serialize};

use super::EncodedFrame;
use crate::{Error, Result};

/// Largest encoded frame sent or accepted.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// `postcard` size of [`MediaHeader::Video`] with every field at its maximum.
const MAX_HEADER: usize = 46;
/// Keeps sums of timestamps in `i64` microseconds from overflowing.
const MAX_CAPTURE_US: u64 = 1 << 60;

/// Source to viewer. The payload of `Video` follows the header unframed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaHeader {
    Video(VideoHeader),
    /// Sent while there is nothing else to send. `frame` is the newest frame
    /// sent completely, so the viewer notices when its tail was lost.
    Idle {
        seq: u32,
        sent_us: u32,
        frame: Option<u32>,
    },
}

/// One shard of a frame. The data shards are the frame cut into `shard_len`
/// pieces, the last one sent unpadded; `parity` Reed-Solomon shards follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoHeader {
    /// Counts every datagram of the stream, resends included. Wraps.
    pub seq: u32,
    /// Send time on the source's stream clock. Wraps.
    pub sent_us: u32,
    pub frame: u32,
    pub capture_us: u64,
    pub reference: Option<u32>,
    /// Bytes of the whole frame.
    pub len: u32,
    pub shard_len: u16,
    pub parity: u16,
    pub shard: u16,
}

impl VideoHeader {
    /// Number of data shards.
    pub fn data(&self) -> usize {
        (self.len as usize).div_ceil(usize::from(self.shard_len).max(1))
    }

    /// Number of data and parity shards.
    pub(super) fn total(&self) -> usize {
        self.data() + usize::from(self.parity)
    }

    /// Payload bytes of `shard`.
    fn payload_len(&self, shard: usize) -> usize {
        let shard_len = usize::from(self.shard_len);
        if shard + 1 == self.data() {
            self.len as usize - shard * shard_len
        } else {
            shard_len
        }
    }

    /// The fields that all packets of a frame share.
    pub(super) fn common(&self) -> VideoHeader {
        VideoHeader {
            seq: 0,
            sent_us: 0,
            shard: 0,
            ..*self
        }
    }

    fn check(&self, payload: usize) -> Result<(), &'static str> {
        if !(1..=MAX_FRAME_BYTES).contains(&(self.len as usize)) {
            return Err("frame length");
        }
        if self.shard_len < 2 || !self.shard_len.is_multiple_of(2) {
            return Err("shard length");
        }
        if !shards_supported(self.data(), self.parity.into()) {
            return Err("shard count");
        }
        if usize::from(self.shard) >= self.total() {
            return Err("shard index");
        }
        if payload != self.payload_len(self.shard.into()) {
            return Err("payload length");
        }
        if self.frame == u32::MAX || self.reference.is_some_and(|r| r >= self.frame) {
            return Err("frame number");
        }
        if self.capture_us > MAX_CAPTURE_US {
            return Err("capture time");
        }
        Ok(())
    }
}

/// Parity never exceeds the data: that bounds the decoder's working memory
/// to about four times the frame. The rest is the limit of the codec, and
/// that a shard index fits `u16`.
fn shards_supported(data: usize, parity: usize) -> bool {
    data + parity <= usize::from(u16::MAX)
        && parity <= data
        && (parity == 0 || ReedSolomonDecoder::supports(data, parity))
}

/// Encodes a media datagram.
pub(super) fn encode(header: &MediaHeader, payload: &[u8]) -> Vec<u8> {
    let buffer = Vec::with_capacity(MAX_HEADER + payload.len());
    let mut bytes = postcard::to_extend(header, buffer).expect("headers always serialize");
    bytes.extend_from_slice(payload);
    bytes
}

/// Decodes and validates a media datagram.
pub(super) fn decode(datagram: &[u8]) -> Result<(MediaHeader, &[u8])> {
    let (header, payload) = postcard::take_from_bytes::<MediaHeader>(datagram)
        .map_err(|e| Error::Protocol(format!("undecodable media datagram: {e}")))?;
    match &header {
        MediaHeader::Video(h) => h.check(payload.len()),
        MediaHeader::Idle { frame, .. } if *frame == Some(u32::MAX) => Err("frame number"),
        MediaHeader::Idle { .. } => Ok(()),
    }
    .map_err(|field| Error::Protocol(format!("invalid {field} in a media datagram")))?;
    Ok((header, payload))
}

/// How `frame` is cut into datagrams of at most `max_datagram` bytes, with
/// `parity` (a ratio) of redundancy.
pub(super) fn split(frame: &EncodedFrame, max_datagram: usize, parity: f64) -> Result<VideoHeader> {
    let len = frame.data.len();
    let room = max_datagram
        .saturating_sub(MAX_HEADER)
        .min(usize::from(u16::MAX));
    // A frame that fits one shard needs no larger parity shard than itself.
    let shard_len = (room & !1).min(len.next_multiple_of(2));
    let header = VideoHeader {
        seq: 0,
        sent_us: 0,
        frame: frame.frame,
        capture_us: frame.capture.as_micros() as u64,
        reference: frame.reference,
        len: len.min(u32::MAX as usize) as u32,
        shard_len: shard_len as u16,
        parity: 0,
        shard: 0,
    };
    let header = VideoHeader {
        parity: (header.data() as f64 * parity).ceil() as u16,
        ..header
    };
    header
        .check(header.payload_len(0))
        .map_err(|field| Error::Video(format!("cannot send a frame of {len} bytes: {field}")))?;
    Ok(header)
}

/// The parity shards of a frame, one after the other.
pub(super) fn parity_shards(header: &VideoHeader, data: &[u8]) -> Result<Vec<u8>> {
    let shard_len = usize::from(header.shard_len);
    let mut encoder =
        ReedSolomonEncoder::new(header.data(), header.parity.into(), shard_len).map_err(fec)?;
    for shard in data.chunks(shard_len) {
        encoder
            .add_original_shard(padded(shard, shard_len))
            .map_err(fec)?;
    }
    let encoded = encoder.encode().map_err(fec)?;
    Ok(encoded.recovery_iter().flatten().copied().collect())
}

/// Joins a frame from its shards, rebuilding missing data shards from parity.
/// Needs at least as many shards as there are data shards.
pub(super) fn join(header: &VideoHeader, shards: &BTreeMap<u16, Vec<u8>>) -> Result<Vec<u8>> {
    let (data, shard_len) = (header.data(), usize::from(header.shard_len));
    let mut frame = Vec::with_capacity(data * shard_len);
    if shards.range(..data as u16).count() == data {
        shards
            .range(..data as u16)
            .for_each(|(_, s)| frame.extend_from_slice(s));
        return Ok(frame);
    }
    let mut decoder =
        ReedSolomonDecoder::new(data, header.parity.into(), shard_len).map_err(fec)?;
    for (&index, shard) in shards {
        match usize::from(index).checked_sub(data) {
            None => decoder.add_original_shard(index.into(), padded(shard, shard_len)),
            Some(parity) => decoder.add_recovery_shard(parity, shard),
        }
        .map_err(fec)?;
    }
    let decoded = decoder.decode().map_err(fec)?;
    for index in 0..data {
        match shards.get(&(index as u16)) {
            Some(shard) => frame.extend_from_slice(shard),
            None => frame.extend_from_slice(decoded.restored_original(index).unwrap_or_default()),
        }
    }
    frame.truncate(header.len as usize);
    Ok(frame)
}

fn padded(shard: &[u8], len: usize) -> std::borrow::Cow<'_, [u8]> {
    if shard.len() == len {
        return shard.into();
    }
    let mut full = shard.to_vec();
    full.resize(len, 0);
    full.into()
}

fn fec(e: reed_solomon_simd::Error) -> Error {
    Error::Video(format!("parity: {e}"))
}

/// Viewer to source, every 20 ms and whenever something is missing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Feedback {
    /// Counts the reports. Wraps.
    pub report: u32,
    pub highest_seq: Option<u32>,
    /// Datagrams and bytes received since the stream started.
    pub received: u32,
    pub bytes: u64,
    /// Standing queue: the smallest queueing delay since the last report.
    pub delay_us: u32,
    /// The newest frame delivered to the decoder. Later frames may predict
    /// from it.
    pub newest: Option<u32>,
    /// The newest frame that the viewer gave up on. It needs a later one that
    /// predicts from `newest`, or a keyframe.
    pub refresh: Option<u32>,
    pub nacks: Vec<Nack>,
}

/// Missing shards of one frame as (first, count); an empty list means all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nack {
    pub frame: u32,
    pub shards: Vec<(u16, u16)>,
}

impl Feedback {
    /// Encodes the report, dropping the end of the NACK list if it does not
    /// fit `max_datagram`. What was dropped is asked for again later.
    pub fn encode(mut self, max_datagram: usize) -> Vec<u8> {
        loop {
            let bytes = postcard::to_stdvec(&self).expect("reports always serialize");
            if bytes.len() <= max_datagram {
                return bytes;
            }
            match self.nacks.last_mut() {
                None => return bytes,
                Some(nack) if nack.shards.len() > 1 => {
                    nack.shards.truncate(nack.shards.len() / 2);
                }
                Some(_) => {
                    self.nacks.pop();
                }
            }
        }
    }

    pub fn decode(datagram: &[u8]) -> Result<Feedback> {
        postcard::from_bytes(datagram)
            .map_err(|e| Error::Protocol(format!("undecodable feedback: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn frame(len: usize) -> EncodedFrame {
        EncodedFrame {
            frame: 7,
            capture: Duration::from_micros(123_456),
            reference: Some(6),
            data: (0..len).map(|i| (i * 31 + i / 251) as u8).collect(),
        }
    }

    /// All shards of a frame, as the receiver stores them.
    fn shards(header: &VideoHeader, data: &[u8]) -> BTreeMap<u16, Vec<u8>> {
        let len = usize::from(header.shard_len);
        let parity = parity_shards(header, data).unwrap();
        data.chunks(len)
            .chain(parity.chunks(len))
            .map(<[u8]>::to_vec)
            .enumerate()
            .map(|(i, s)| (i as u16, s))
            .collect()
    }

    #[test]
    fn datagrams_fit_the_limit_with_the_largest_header() {
        let header = VideoHeader {
            seq: u32::MAX,
            sent_us: u32::MAX,
            frame: u32::MAX,
            capture_us: u64::MAX,
            reference: Some(u32::MAX),
            len: u32::MAX,
            shard_len: u16::MAX,
            parity: u16::MAX,
            shard: u16::MAX,
        };
        assert_eq!(encode(&MediaHeader::Video(header), &[]).len(), MAX_HEADER);
        let header = split(&frame(100_000), 1200, 0.1).unwrap();
        assert_eq!(header.shard_len, 1154);
        assert_eq!(header.data(), 87);
        assert_eq!(header.parity, 9);
    }

    #[test]
    fn any_shards_as_many_as_the_data_rebuild_the_frame() {
        // Odd sizes, an exact multiple and frames of a single byte and shard.
        for len in [1, 333, 1154, 2308, 10_001] {
            let frame = frame(len);
            let header = split(&frame, 1200, 0.3).unwrap();
            let all = shards(&header, &frame.data);
            let parity = usize::from(header.parity);
            assert!(parity >= 1);
            for first_lost in 0..header.data() {
                let lost = first_lost..first_lost + parity;
                let kept = all
                    .iter()
                    .filter(|(i, _)| !lost.contains(&usize::from(**i)))
                    .map(|(i, s)| (*i, s.clone()))
                    .collect();
                assert_eq!(join(&header, &kept).unwrap(), frame.data, "{len} {lost:?}");
            }
        }
    }

    #[test]
    fn invalid_headers_are_refused() {
        let good = split(&frame(5_000), 1200, 0.2).unwrap();
        let payload = vec![0; 2000];
        let accepts = |h: VideoHeader, len: usize| {
            decode(&encode(&MediaHeader::Video(h), &payload[..len])).is_ok()
        };
        let full = usize::from(good.shard_len);
        assert!(accepts(good, full));
        let last = VideoHeader { shard: 4, ..good };
        assert!(accepts(last, 5_000 - 4 * full));
        assert!(!accepts(last, full));
        assert!(!accepts(good, full - 1));
        for bad in [
            VideoHeader { len: 0, ..good },
            VideoHeader {
                len: MAX_FRAME_BYTES as u32 + 1,
                ..good
            },
            VideoHeader {
                shard_len: 0,
                ..good
            },
            VideoHeader {
                shard_len: good.shard_len + 1,
                ..good
            },
            VideoHeader {
                shard_len: 2,
                len: 1 << 20,
                ..good
            },
            // More parity than data would cost memory nobody sent.
            VideoHeader { parity: 6, ..good },
            VideoHeader { shard: 6, ..good },
            VideoHeader {
                reference: Some(7),
                ..good
            },
            VideoHeader {
                frame: u32::MAX,
                ..good
            },
            VideoHeader {
                capture_us: u64::MAX,
                ..good
            },
        ] {
            let len = usize::from(bad.shard_len).min(2000);
            assert!(!accepts(bad, len), "{bad:?}");
        }
    }

    #[test]
    fn unsendable_frames_are_errors() {
        assert!(split(&frame(0), 1200, 0.0).is_err());
        assert!(split(&frame(MAX_FRAME_BYTES + 1), 1200, 0.0).is_err());
        assert!(split(&frame(100), 40, 0.0).is_err());
        assert!(split(&frame(MAX_FRAME_BYTES), 1200, 0.3).is_ok());
    }

    #[test]
    fn feedback_is_trimmed_to_the_datagram() {
        let nack = |frame| Nack {
            frame,
            shards: (0..200).map(|i| (i * 300, 200)).collect(),
        };
        let feedback = Feedback {
            report: 9,
            nacks: (0..5).map(nack).collect(),
            ..Feedback::default()
        };
        let bytes = feedback.clone().encode(1200);
        assert!(bytes.len() <= 1200);
        let decoded = Feedback::decode(&bytes).unwrap();
        // What is kept is the start of the list, and at least half the room
        // is used.
        assert!(bytes.len() > 600);
        assert_eq!(decoded.report, 9);
        for (kept, full) in decoded.nacks.iter().zip(&feedback.nacks) {
            assert!(!kept.shards.is_empty());
            assert!(full.shards.starts_with(&kept.shards));
        }
    }
}
