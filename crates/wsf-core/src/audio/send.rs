//! The source's side of an audio stream: capture in the device's format to
//! 48 kHz frames, Opus, datagrams with the previous frame as well, and
//! sending only while the listener reports (D24's rule).

use std::time::Duration;

use super::{
    AudioConfig, AudioDatagram, AudioFeedback, AudioFormat, Encoder, FRAME_SAMPLES, Resampler,
    SAMPLE_RATE, remix,
};
use crate::Result;
use crate::audio::resample::MAX_INPUT;

/// Without feedback for this long the source stops sending.
const SILENCE: Duration = Duration::from_millis(500);
/// Before the first feedback.
const FIRST_SILENCE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SenderStats {
    /// Frames encoded.
    pub frames: u32,
    /// Datagrams sent.
    pub sent: u32,
    /// Sending stopped because feedback stopped.
    pub paused: bool,
    /// The listener's latest report.
    pub feedback: Option<AudioFeedback>,
}

pub struct AudioSender {
    channels: usize,
    encoder: Encoder,
    /// The capture's format, and its resampler unless it runs at 48 kHz.
    capture: Option<(AudioFormat, Option<Resampler>)>,
    remixed: Vec<f32>,
    resampled: Vec<f32>,
    /// 48 kHz samples toward the next frame.
    frame: Vec<f32>,
    seq: u32,
    previous: Option<Vec<u8>>,
    start: Duration,
    last_feedback: Option<Duration>,
    stats: SenderStats,
}

impl AudioSender {
    pub fn new(config: &AudioConfig, now: Duration) -> Result<AudioSender> {
        Ok(AudioSender {
            channels: usize::from(config.channels),
            encoder: Encoder::new(config)?,
            capture: None,
            remixed: Vec::new(),
            resampled: Vec::new(),
            frame: Vec::new(),
            seq: 0,
            previous: None,
            start: now,
            last_feedback: None,
            stats: SenderStats::default(),
        })
    }

    pub fn stats(&self) -> SenderStats {
        self.stats
    }

    pub fn feedback(&mut self, now: Duration, feedback: AudioFeedback) {
        self.last_feedback = Some(now);
        self.stats.feedback = Some(feedback);
    }

    /// Whether the listener reported recently enough.
    fn sending(&self, now: Duration) -> bool {
        match self.last_feedback {
            Some(at) => now.saturating_sub(at) < SILENCE,
            None => now.saturating_sub(self.start) < FIRST_SILENCE,
        }
    }

    /// Takes a chunk of capture in `format` and returns the datagrams to send
    /// now, each at most `max_datagram` bytes; 0: none. Frames count on
    /// whether they are sent or not, so frame numbers stay on the source's
    /// clock.
    pub fn push(
        &mut self,
        now: Duration,
        format: AudioFormat,
        samples: &[f32],
        max_datagram: usize,
    ) -> Vec<Vec<u8>> {
        if !format.is_valid() {
            return Vec::new();
        }
        if self.capture.as_ref().is_none_or(|(f, _)| *f != format) {
            let resampler = (format.rate != SAMPLE_RATE)
                .then(|| Resampler::new(self.channels, format.rate, SAMPLE_RATE));
            self.capture = Some((format, resampler));
        }
        let from = usize::from(format.channels);
        remix(samples, from, self.channels, &mut self.remixed);
        match self.capture.as_mut().and_then(|(_, r)| r.as_mut()) {
            Some(resampler) => {
                resampler.push(&self.remixed);
                self.resampled.resize(4096 * self.channels, 0.0);
                loop {
                    let written = resampler.pull(&mut self.resampled);
                    let end = written * self.channels;
                    self.frame.extend_from_slice(&self.resampled[..end]);
                    if end < self.resampled.len() {
                        break;
                    }
                }
            }
            None => {
                let bounded = self.remixed.iter().map(|x| match x.is_finite() {
                    true => x.clamp(-MAX_INPUT, MAX_INPUT),
                    false => 0.0,
                });
                self.frame.extend(bounded);
            }
        }
        let paused = !self.sending(now);
        self.stats.paused = paused;
        let mut datagrams = Vec::new();
        let size = FRAME_SAMPLES * self.channels;
        while self.frame.len() >= size {
            let pcm: Vec<f32> = self.frame.drain(..size).collect();
            let packet = match self.encoder.encode(&pcm) {
                Ok(packet) => packet,
                Err(e) => {
                    tracing::debug!("cannot encode a frame: {e}");
                    continue;
                }
            };
            if max_datagram > 0 && !paused {
                let with_previous = AudioDatagram::Frames {
                    seq: self.seq,
                    current: &packet,
                    previous: self.previous.as_deref(),
                }
                .encode();
                let datagram = if with_previous.len() <= max_datagram {
                    with_previous
                } else {
                    AudioDatagram::Frames {
                        seq: self.seq,
                        current: &packet,
                        previous: None,
                    }
                    .encode()
                };
                if datagram.len() <= max_datagram {
                    datagrams.push(datagram);
                    self.stats.sent = self.stats.sent.saturating_add(1);
                }
            }
            self.previous = Some(packet);
            self.seq = self.seq.wrapping_add(1);
            self.stats.frames = self.stats.frames.saturating_add(1);
        }
        datagrams
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{AudioSource, toc_ok};

    fn parse(datagram: &[u8]) -> (u32, bool) {
        match AudioDatagram::parse(datagram).unwrap() {
            AudioDatagram::Frames {
                seq,
                current,
                previous,
            } => {
                assert!(toc_ok(current));
                (seq, previous.is_some())
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn capture_becomes_numbered_frames_with_the_previous_one() {
        let config = AudioConfig::for_source(AudioSource::Microphone);
        let mut sender = AudioSender::new(&config, Duration::ZERO).unwrap();
        // 44.1 kHz stereo in chunks of 7 ms: 1 s gives 100 frames, less the
        // resampler's look-ahead.
        let format = AudioFormat {
            rate: 44_100,
            channels: 2,
        };
        let chunk = vec![0.1; 2 * 441 * 7 / 10];
        let mut sent = Vec::new();
        for n in 0..143 {
            let now = Duration::from_millis(7 * n);
            sent.extend(sender.push(now, format, &chunk, 1200));
        }
        let parsed: Vec<_> = sent.iter().map(|d| parse(d)).collect();
        assert!((98..=100).contains(&parsed.len()), "{}", parsed.len());
        for (n, (seq, previous)) in parsed.iter().enumerate() {
            assert_eq!((*seq, *previous), (n as u32, n > 0));
        }
        // Too small for two packets: one; too small for one: none.
        let one = sender.push(Duration::from_millis(1001), format, &[0.1; 2 * 441], 150);
        assert!(one.iter().all(|d| !parse(d).1) && !one.is_empty());
        let none = sender.push(Duration::from_millis(1011), format, &[0.1; 2 * 441], 10);
        assert!(none.is_empty());
        assert_eq!(sender.stats().frames, sender.stats().sent + 1);
    }

    #[test]
    fn sending_stops_while_feedback_is_silent() {
        let config = AudioConfig::for_source(AudioSource::System);
        let mut sender = AudioSender::new(&config, Duration::ZERO).unwrap();
        let format = AudioFormat {
            rate: 48_000,
            channels: 2,
        };
        let frame = vec![0.0; 2 * FRAME_SAMPLES];
        let push = |sender: &mut AudioSender, ms| {
            sender
                .push(Duration::from_millis(ms), format, &frame, 1200)
                .len()
        };
        // 2 s without any report, then nothing.
        assert_eq!(push(&mut sender, 1990), 1);
        assert_eq!(push(&mut sender, 2000), 0);
        assert!(sender.stats().paused);
        // A report restarts it for 500 ms.
        sender.feedback(Duration::from_millis(2100), AudioFeedback::default());
        assert_eq!(push(&mut sender, 2590), 1);
        assert_eq!(push(&mut sender, 2600), 0);
        // Frames counted on while paused.
        sender.feedback(Duration::from_millis(2700), AudioFeedback::default());
        let datagram = sender.push(Duration::from_millis(2700), format, &frame, 1200);
        assert_eq!(parse(&datagram[0]).0, 4);
    }
}
