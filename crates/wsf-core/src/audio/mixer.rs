//! The listener's mixer (D49 point 7): one output for every stream. Each
//! stream has a decoder, a jitter buffer, a resampler from 48 kHz to the
//! output's rate with the drift correction, and its own volume and mute.

use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::time::Duration;

use super::{
    AudioConfig, AudioFeedback, AudioFormat, Decoder, DriftController, FRAME_SAMPLES, JitterBuffer,
    JitterStats, Playout, Resampler, SAMPLE_RATE, remix, resample,
};
use crate::Result;

/// The gain of a volume from 0 to 100: its square, so that the steps sound
/// even. Muted is silent whatever the volume.
pub fn gain(volume: u8, muted: bool) -> f32 {
    if muted {
        return 0.0;
    }
    (f32::from(volume.min(100)) / 100.0).powi(2)
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TrackStats {
    pub jitter: JitterStats,
    /// `None` before playing started.
    pub delay: Option<Duration>,
    pub target: Duration,
    /// The drift correction now, in parts per million: positive plays faster.
    pub correction_ppm: i32,
}

struct Track {
    channels: usize,
    jitter: JitterBuffer,
    decoder: Decoder,
    /// Made for the output rate in the first field.
    resampler: Option<(u32, Resampler)>,
    drift: DriftController,
    /// With the drift correction (always, except in a test).
    compensate: bool,
    volume: u8,
    muted: bool,
    /// One decoded frame.
    frame: Vec<f32>,
    /// The buffer delay at the start of the last render, in seconds.
    delay: Option<f64>,
}

impl Track {
    /// Fills `out` (interleaved at the stream's channels) at `rate`.
    fn render(&mut self, now: Duration, rate: u32, out: &mut [f32]) {
        let ch = self.channels;
        if self.resampler.as_ref().is_none_or(|(r, _)| *r != rate) {
            self.resampler = Some((rate, Resampler::new(ch, SAMPLE_RATE, rate)));
        }
        let Some((_, resampler)) = &mut self.resampler else {
            return;
        };
        // How far this buffer reaches beyond the audio decoded so far.
        let lead = resampler.shortfall(out.len() / ch) / f64::from(SAMPLE_RATE);
        self.jitter.trim(now, lead);
        self.delay = self.jitter.delay(now, lead);
        if let Some(delay) = self.delay
            && self.compensate
        {
            let error = delay - self.jitter.target().as_secs_f64();
            let correction = self.drift.update(now.as_secs_f64(), error);
            resampler.set_correction(correction);
        }
        let mut written = 0;
        while written * ch < out.len() {
            written += resampler.pull(&mut out[written * ch..]);
            if written * ch == out.len() {
                break;
            }
            match self.jitter.next_frame(now, lead) {
                Playout::Wait => {
                    out[written * ch..].fill(0.0);
                    break;
                }
                Playout::Frame(packet) => {
                    let decode = || self.decoder.decode(packet.as_deref(), &mut self.frame);
                    if std::panic::catch_unwind(AssertUnwindSafe(decode)).is_err() {
                        // A bug in the codec costs this frame and the
                        // decoder's state, not the output's thread.
                        tracing::debug!("the Opus decoder panicked; it starts again");
                        self.frame.fill(0.0);
                        if let Ok(decoder) = Decoder::new(self.channels as u8) {
                            self.decoder = decoder;
                        }
                    }
                    resampler.push(&self.frame);
                }
            }
        }
    }

    fn stats(&self) -> TrackStats {
        TrackStats {
            jitter: self.jitter.stats(),
            delay: self.delay.map(|d| Duration::from_secs_f64(d.max(0.0))),
            target: self.jitter.target(),
            correction_ppm: (self.drift.correction() * 1e6).round() as i32,
        }
    }
}

/// The streams the listener plays, by the node's number for each.
#[derive(Default)]
pub struct Mixer {
    tracks: BTreeMap<u64, Track>,
    /// One track's output, then mapped to the output's channels.
    rendered: Vec<f32>,
    mapped: Vec<f32>,
}

impl Mixer {
    pub fn add(&mut self, id: u64, config: &AudioConfig, volume: u8, muted: bool) -> Result<()> {
        let channels = usize::from(config.channels);
        let track = Track {
            channels,
            jitter: JitterBuffer::new(),
            decoder: Decoder::new(config.channels)?,
            resampler: None,
            drift: DriftController::default(),
            compensate: true,
            volume,
            muted,
            frame: vec![0.0; FRAME_SAMPLES * channels],
            delay: None,
        };
        self.tracks.insert(id, track);
        Ok(())
    }

    pub fn remove(&mut self, id: u64) {
        self.tracks.remove(&id);
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    pub fn set_volume(&mut self, id: u64, volume: u8, muted: bool) {
        if let Some(track) = self.tracks.get_mut(&id) {
            (track.volume, track.muted) = (volume, muted);
        }
    }

    /// Plays a track without drift correction, to show what the correction
    /// does.
    #[cfg(test)]
    pub(crate) fn without_compensation(&mut self, id: u64) {
        if let Some(track) = self.tracks.get_mut(&id) {
            track.compensate = false;
        }
    }

    /// A datagram's packets for track `id` arrived at `now`.
    pub fn arrive(
        &mut self,
        id: u64,
        now: Duration,
        seq: u32,
        current: &[u8],
        previous: Option<&[u8]>,
    ) {
        if let Some(track) = self.tracks.get_mut(&id) {
            track.jitter.arrive(now, seq, current, previous);
        }
    }

    /// What the listener tells the source of track `id`.
    pub fn feedback(&self, id: u64) -> Option<AudioFeedback> {
        let track = self.tracks.get(&id)?;
        let stats = track.stats();
        let delay = stats.delay.unwrap_or_default().as_micros();
        Some(AudioFeedback {
            highest: track.jitter.highest(),
            concealed: stats.jitter.concealed,
            delay_us: u32::try_from(delay).unwrap_or(u32::MAX),
        })
    }

    pub fn stats(&self, id: u64) -> Option<TrackStats> {
        Some(self.tracks.get(&id)?.stats())
    }

    /// Builds what [`Mixer::fill`] needs for `format` if it is not there yet.
    /// Call it on the output's thread before taking the lock of the mixer, so
    /// that nothing is built while the lock is held.
    pub fn prepare(format: AudioFormat) {
        if format.is_valid() {
            resample::table(SAMPLE_RATE, format.rate);
        }
    }

    /// The output's callback: the sum of all tracks at `format`, clamped to
    /// ±1. A track that has not started yet, or is muted, adds nothing.
    pub fn fill(&mut self, now: Duration, format: AudioFormat, out: &mut [f32]) {
        out.fill(0.0);
        if !format.is_valid() {
            return;
        }
        let out_channels = usize::from(format.channels);
        let frames = out.len() / out_channels;
        for track in self.tracks.values_mut() {
            self.rendered.resize(frames * track.channels, 0.0);
            track.render(now, format.rate, &mut self.rendered);
            let gain = gain(track.volume, track.muted);
            if gain == 0.0 {
                continue;
            }
            remix(
                &self.rendered,
                track.channels,
                out_channels,
                &mut self.mapped,
            );
            for (o, s) in out.iter_mut().zip(&self.mapped) {
                *o += gain * s;
            }
        }
        for o in out.iter_mut() {
            *o = o.clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{AudioSource, Encoder, FRAME};

    const OUT: AudioFormat = AudioFormat {
        rate: 48_000,
        channels: 2,
    };

    /// A mixer with a track per config that plays a 1 kHz sine of amplitude
    /// `level` in each channel (mono, or left and right; negative: inverted),
    /// for 300 ms. Returns the last 10 ms of output.
    fn mixed(tracks: &[(AudioConfig, [f32; 2], u8, bool)], format: AudioFormat) -> Vec<f32> {
        let mut mixer = Mixer::default();
        let mut encoders = Vec::new();
        for (id, (config, _, volume, muted)) in tracks.iter().enumerate() {
            mixer.add(id as u64, config, *volume, *muted).unwrap();
            encoders.push(Encoder::new(config).unwrap());
        }
        let mut out = vec![0.0; format.rate as usize / 100 * usize::from(format.channels)];
        for n in 0..30u32 {
            let now = FRAME * n;
            for (id, ((config, level, ..), encoder)) in tracks.iter().zip(&mut encoders).enumerate()
            {
                let channels = usize::from(config.channels);
                let w = std::f32::consts::TAU * 1000.0 / 48_000.0;
                let pcm: Vec<f32> = (0..FRAME_SAMPLES * channels)
                    .map(|i| level[i % channels] * (w * (i / channels) as f32).sin())
                    .collect();
                let packet = encoder.encode(&pcm).unwrap();
                mixer.arrive(id as u64, now, n, &packet, None);
            }
            mixer.fill(now, format, &mut out);
        }
        out
    }

    fn channel(out: &[f32], channel: usize, channels: usize) -> Vec<f32> {
        out.iter()
            .skip(channel)
            .step_by(channels)
            .copied()
            .collect()
    }

    /// The amplitude of the sine in a channel of `out`.
    fn amplitude(out: &[f32], ch: usize, channels: usize) -> f32 {
        let samples = channel(out, ch, channels);
        let power = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
        (2.0 * power).sqrt()
    }

    /// Whether the two channels of a stereo output are in phase.
    fn in_phase(out: &[f32]) -> bool {
        out.chunks(2).map(|f| f[0] * f[1]).sum::<f32>() > 0.0
    }

    #[test]
    fn volume_is_squared_and_mute_is_silence() {
        assert_eq!(gain(100, false), 1.0);
        assert_eq!(gain(50, false), 0.25);
        assert_eq!(gain(0, false), 0.0);
        assert_eq!(gain(200, false), 1.0);
        assert_eq!(gain(100, true), 0.0);
    }

    /// A sine survives Opus closely enough to tell where it went.
    #[test]
    fn tracks_are_mapped_scaled_summed_and_clamped() {
        let stereo = AudioConfig::for_source(AudioSource::System);
        let mono = AudioConfig::for_source(AudioSource::Microphone);
        let near = |a: f32, b: f32| (a - b).abs() < 0.02;
        // Stereo stays apart; mono goes to both channels.
        let out = mixed(&[(stereo, [0.4, -0.2], 100, false)], OUT);
        let (left, right) = (amplitude(&out, 0, 2), amplitude(&out, 1, 2));
        assert!(near(left, 0.4) && near(right, 0.2), "{left} {right}");
        assert!(!in_phase(&out));
        let out = mixed(&[(mono, [0.3, 0.0], 100, false)], OUT);
        let (left, right) = (amplitude(&out, 0, 2), amplitude(&out, 1, 2));
        assert!(near(left, 0.3) && near(right, 0.3), "{left} {right}");
        assert!(in_phase(&out));
        // Stereo to a mono output is averaged.
        let mono_out = AudioFormat { channels: 1, ..OUT };
        let out = mixed(&[(stereo, [0.4, -0.2], 100, false)], mono_out);
        assert!(
            near(amplitude(&out, 0, 1), 0.1),
            "{}",
            amplitude(&out, 0, 1)
        );
        // Volume 50 is a quarter, a muted track adds nothing, the rest add up.
        let out = mixed(
            &[
                (mono, [0.4, 0.0], 50, false),
                (mono, [0.5, 0.0], 100, true),
                (stereo, [0.2, 0.2], 100, false),
            ],
            OUT,
        );
        assert!(
            near(amplitude(&out, 0, 2), 0.3),
            "{}",
            amplitude(&out, 0, 2)
        );
        // The sum is clamped to full scale.
        let loud = [
            (mono, [0.8, 0.0], 100, false),
            (stereo, [0.8, 0.8], 100, false),
        ];
        let out = mixed(&loud, OUT);
        assert!(out.iter().all(|s| s.abs() <= 1.0));
        let flat = out.iter().filter(|s| s.abs() == 1.0).count();
        assert!(flat > out.len() / 4, "{flat}");
    }

    /// A panic in the decoder costs a concealed frame, not the output's
    /// thread: the track plays on with a new decoder.
    #[test]
    fn a_panicking_decoder_is_replaced() {
        let config = AudioConfig::for_source(AudioSource::Microphone);
        let mut mixer = Mixer::default();
        mixer.add(1, &config, 100, false).unwrap();
        let mut encoder = Encoder::new(&config).unwrap();
        let w = std::f32::consts::TAU * 1000.0 / 48_000.0;
        let mut out = vec![0.0; 960];
        for n in 0..30u32 {
            let first = n as usize * FRAME_SAMPLES;
            let pcm: Vec<f32> = (first..first + FRAME_SAMPLES)
                .map(|i| 0.3 * (w * i as f32).sin())
                .collect();
            mixer.arrive(1, FRAME * n, n, &encoder.encode(&pcm).unwrap(), None);
            if n == 10 {
                mixer.tracks.get_mut(&1).unwrap().decoder.panic_next = true;
            }
            mixer.fill(FRAME * n, OUT, &mut out);
        }
        let left = amplitude(&out, 0, 2);
        assert!((left - 0.3).abs() < 0.02, "{left}");
        assert!(!mixer.tracks[&1].decoder.panic_next);
    }

    #[test]
    fn nothing_plays_before_the_first_frames_waited() {
        let mut mixer = Mixer::default();
        let config = AudioConfig::for_source(AudioSource::Microphone);
        mixer.add(1, &config, 100, false).unwrap();
        let mut out = vec![1.0; 960];
        mixer.fill(Duration::ZERO, OUT, &mut out);
        assert!(out.iter().all(|s| *s == 0.0));
        assert_eq!(mixer.stats(1).unwrap().delay, None);
        let feedback = mixer.feedback(1).unwrap();
        assert_eq!((feedback.highest, feedback.concealed), (None, 0));
    }
}
