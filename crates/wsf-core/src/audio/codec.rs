//! Opus through `opus-pure` (D48): 10 ms frames at 48 kHz, CELT only,
//! constant bitrate. Packets from peers are checked before they are decoded,
//! and what comes out is bounded before it reaches the mixer.

use opus_pure::{Application, OpusDecoder, OpusEncoder, RateControl};

use super::{AudioConfig, FRAME_SAMPLES, SAMPLE_RATE};
use crate::{Error, Result};

/// Largest packet: one byte of TOC and a frame of at most 1275 bytes.
pub const MAX_PACKET: usize = 1 + 1275;
/// Bound of decoded samples before the mixer.
const MAX_SAMPLE: f32 = 2.0;

fn opus_error(e: opus_pure::Error) -> Error {
    Error::Audio(format!("Opus: {e}"))
}

/// Whether the decoder takes `packet`: one frame (code 0) of CELT, 10 ms, as
/// the source sends (D48), 1 to [`MAX_PACKET`] bytes. RFC 6716 section 3.1:
/// configurations 18, 22, 26 and 30 are CELT's 10 ms ones; SILK and hybrid
/// frames are refused, so their decoders are never reached from a peer.
pub fn toc_ok(packet: &[u8]) -> bool {
    let Some(&toc) = packet.first() else {
        return false;
    };
    let config = toc >> 3;
    config >= 16 && config % 4 == 2 && toc & 0b11 == 0 && packet.len() <= MAX_PACKET
}

pub struct Encoder {
    opus: OpusEncoder,
    channels: usize,
    packet: Vec<u8>,
}

impl Encoder {
    pub fn new(config: &AudioConfig) -> Result<Encoder> {
        let channels = usize::from(config.channels);
        let rate = SAMPLE_RATE as i32;
        let mut opus = OpusEncoder::new(rate, channels, Application::RestrictedLowDelay)
            .map_err(opus_error)?;
        opus.bitrate_bps = config.bitrate_kbps as i32 * 1000;
        opus.rate_control = RateControl::Cbr;
        // No DTX: the listener reads the source's clock from a steady rate.
        opus.use_dtx = false;
        Ok(Encoder {
            opus,
            channels,
            packet: vec![0; MAX_PACKET],
        })
    }

    /// One frame of [`FRAME_SAMPLES`] interleaved samples per channel.
    pub fn encode(&mut self, pcm: &[f32]) -> Result<Vec<u8>> {
        if pcm.len() != FRAME_SAMPLES * self.channels {
            return Err(Error::Audio(format!("a frame of {} samples", pcm.len())));
        }
        let n = (self.opus)
            .encode(pcm, FRAME_SAMPLES, &mut self.packet)
            .map_err(opus_error)?;
        Ok(self.packet[..n].to_vec())
    }
}

pub struct Decoder {
    opus: OpusDecoder,
    channels: usize,
    /// Makes the next decode panic, as a bug in the codec would.
    #[cfg(test)]
    pub(crate) panic_next: bool,
}

impl Decoder {
    pub fn new(channels: u8) -> Result<Decoder> {
        let channels = usize::from(channels);
        let opus = OpusDecoder::new(SAMPLE_RATE as i32, channels).map_err(opus_error)?;
        Ok(Decoder {
            opus,
            channels,
            #[cfg(test)]
            panic_next: false,
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Decodes one frame into `out` ([`FRAME_SAMPLES`] samples per channel),
    /// or conceals it in one 10 ms step when `packet` is missing, fails
    /// [`toc_ok`] or does not decode. Returns whether it was concealed.
    /// Every sample comes out finite and within ±2.
    pub fn decode(&mut self, packet: Option<&[u8]>, out: &mut [f32]) -> bool {
        #[cfg(test)]
        if std::mem::take(&mut self.panic_next) {
            panic!("a bug in the codec");
        }
        let out = &mut out[..FRAME_SAMPLES * self.channels];
        let usable = packet.filter(|p| toc_ok(p));
        let decoded = usable.and_then(|p| self.opus.decode(p, FRAME_SAMPLES, out).ok());
        let concealed = decoded != Some(FRAME_SAMPLES);
        if concealed && self.opus.decode(&[], FRAME_SAMPLES, out).ok() != Some(FRAME_SAMPLES) {
            out.fill(0.0);
        }
        for sample in out.iter_mut() {
            *sample = if sample.is_finite() {
                sample.clamp(-MAX_SAMPLE, MAX_SAMPLE)
            } else {
                0.0
            };
        }
        concealed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{AudioSource, sine_snr_db};
    use crate::video::mix;

    fn tone(channels: usize, frames: usize, hz: f64) -> Vec<f32> {
        let n = FRAME_SAMPLES * frames;
        let w = std::f64::consts::TAU * hz / f64::from(SAMPLE_RATE);
        (0..n)
            .flat_map(|i| std::iter::repeat_n((0.5 * (w * i as f64).sin()) as f32, channels))
            .collect()
    }

    #[test]
    fn toc_allows_only_one_ten_ms_celt_frame() {
        let ten_ms = [18, 22, 26, 30];
        for config in 0..32u8 {
            for code in 0..4u8 {
                let toc = config << 3 | code;
                let ok = ten_ms.contains(&config) && code == 0;
                assert_eq!(toc_ok(&[toc, 0, 0]), ok, "config {config} code {code}");
                // The stereo bit changes nothing.
                assert_eq!(toc_ok(&[toc | 0b100, 0]), ok);
            }
        }
        assert!(!toc_ok(&[]));
        let mut long = vec![30 << 3; MAX_PACKET + 1];
        assert!(!toc_ok(&long));
        long.pop();
        assert!(toc_ok(&long));
    }

    #[test]
    fn frames_are_celt_ten_ms_at_constant_bitrate() {
        for source in [AudioSource::System, AudioSource::Microphone] {
            let config = AudioConfig::for_source(source);
            let channels = usize::from(config.channels);
            let mut encoder = Encoder::new(&config).unwrap();
            let mut decoder = Decoder::new(config.channels).unwrap();
            let pcm = tone(channels, 100, 1000.0);
            let mut out = vec![0.0; FRAME_SAMPLES * channels];
            let mut decoded = Vec::new();
            let bytes = config.bitrate_kbps as usize * 1000 / 8 / 100;
            for frame in pcm.chunks_exact(FRAME_SAMPLES * channels) {
                let packet = encoder.encode(frame).unwrap();
                // CELT, 10 ms, one frame; every packet of the same size.
                assert!(toc_ok(&packet) && packet[0] >> 3 >= 16, "{:x}", packet[0]);
                assert_eq!(packet.len(), bytes);
                assert!(!decoder.decode(Some(&packet), &mut out));
                decoded.extend(out.iter().step_by(channels));
            }
            // Measured on 2026-12-20: 43 dB for both.
            let snr = sine_snr_db(&decoded[4800..], 1000.0 / f64::from(SAMPLE_RATE));
            assert!(snr > 40.0, "{source:?}: {snr} dB");
            assert!(encoder.encode(&pcm[..10]).is_err());
        }
    }

    /// Random bytes, flipped bits, truncations and wrong TOCs from a peer:
    /// no panic, and every sample is finite and bounded.
    #[test]
    fn damaged_packets_are_concealed_or_decoded_within_bounds() {
        let config = AudioConfig::for_source(AudioSource::System);
        let mut encoder = Encoder::new(&config).unwrap();
        let pcm = tone(2, 50, 440.0);
        let (frames, _) = pcm.as_chunks::<{ FRAME_SAMPLES * 2 }>();
        let good: Vec<Vec<u8>> = frames.iter().map(|f| encoder.encode(f).unwrap()).collect();
        let mut decoder = Decoder::new(2).unwrap();
        let mut out = vec![0.0; FRAME_SAMPLES * 2];
        let mut random = 0x5eed_u64;
        let mut next = || {
            random += 1;
            mix(random)
        };
        let (mut concealed, mut decoded) = (0, 0);
        for round in 0..3000 {
            let mut packet = good[round % good.len()].clone();
            match next() % 5 {
                0 => {
                    let len = 1 + (next() % MAX_PACKET as u64) as usize;
                    packet = (0..len).map(|_| next() as u8).collect();
                    // Through the TOC check, to reach the decoder behind
                    // every configuration it takes, mono or stereo.
                    let config = [18, 22, 26, 30][(next() % 4) as usize];
                    packet[0] = (config << 3) | (packet[0] & 0b100);
                }
                1 => {
                    for _ in 0..1 + next() % 8 {
                        let bit = next() as usize % (packet.len() * 8);
                        packet[bit / 8] ^= 1 << (bit % 8);
                    }
                }
                2 => packet.truncate(next() as usize % packet.len()),
                3 => packet[0] = next() as u8,
                _ => {}
            }
            let was_concealed = decoder.decode(Some(&packet), &mut out);
            if was_concealed {
                concealed += 1;
            } else {
                decoded += 1;
            }
            assert!(out.iter().all(|s| s.is_finite() && s.abs() <= MAX_SAMPLE));
        }
        assert!(concealed > 300 && decoded > 1000, "{concealed} {decoded}");
        // A missing packet is concealed in one 10 ms step.
        assert!(decoder.decode(None, &mut out));
    }
}
