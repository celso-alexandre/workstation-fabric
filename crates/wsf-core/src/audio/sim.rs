//! An `AudioSender` and a `Mixer` joined by a simulated link in virtual time:
//! the source's clock runs fast or slow against the listener's, datagrams
//! are lost and delayed by seeded random amounts both ways, and the listener's
//! output pulls 10 ms at a time. The same seed gives the same run.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use super::{
    AudioConfig, AudioDatagram, AudioFormat, AudioSender, AudioSource, FEEDBACK_INTERVAL, FRAME,
    FRAME_SAMPLES, Mixer, SAMPLE_RATE, sine_cycles, sine_snr_db,
};
use crate::video::mix;

const OUTPUT: AudioFormat = AudioFormat {
    rate: 44_100,
    channels: 2,
};
const TONE_HZ: f64 = 1000.0;
const TRACK: u64 = 7;

/// One direction: 1 ms plus up to `jitter`, and `loss`.
struct Link {
    jitter: Duration,
    loss: f64,
    random: u64,
    flying: BTreeMap<(Duration, u64), Vec<u8>>,
}

impl Link {
    fn new(jitter: Duration, loss: f64, seed: u64) -> Link {
        Link {
            jitter,
            loss,
            random: mix(seed),
            flying: BTreeMap::new(),
        }
    }

    /// From 0 to 1.
    fn random(&mut self) -> f64 {
        self.random = self.random.wrapping_add(1);
        (mix(self.random) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Returns whether it was lost.
    fn send(&mut self, now: Duration, datagram: Vec<u8>) -> bool {
        if self.random() < self.loss {
            return true;
        }
        let at = now + Duration::from_millis(1) + self.jitter.mul_f64(self.random());
        self.flying.insert((at, self.random), datagram);
        false
    }

    fn next(&self) -> Duration {
        self.flying.keys().next().map_or(Duration::MAX, |k| k.0)
    }

    fn arrived(&mut self, now: Duration) -> Option<Vec<u8>> {
        let entry = self.flying.first_entry().filter(|e| e.key().0 <= now)?;
        Some(entry.remove())
    }
}

/// What a run measured after the warm-up.
struct Report {
    /// Largest distance of the buffer delay from its target.
    worst_error: Duration,
    /// The mean drift correction, in ppm.
    correction_ppm: f64,
    concealed: u32,
    late: u32,
    dropped: u32,
    /// Frames whose datagram and the next one were both lost.
    both_lost: u32,
    /// Median SNR of the tone over 100 ms windows, and its frequency.
    snr_db: f64,
    hz: f64,
}

/// 60 s of a 1 kHz tone in stereo from a source whose clock is `ppm` fast,
/// through links with up to 20 ms of jitter and 2 % loss each way. Measures
/// from `warm_up` on.
fn run(ppm: f64, compensate: bool, seed: u64, warm_up: Duration) -> Report {
    let config = AudioConfig::for_source(AudioSource::System);
    let channels = usize::from(config.channels);
    let speed = 1.0 + ppm * 1e-6;
    let mut sender = AudioSender::new(&config, Duration::ZERO).unwrap();
    let mut mixer = Mixer::default();
    mixer.add(TRACK, &config, 100, false).unwrap();
    if !compensate {
        mixer.without_compensation(TRACK);
    }
    let jitter = Duration::from_millis(20);
    let (mut down, mut up) = (
        Link::new(jitter, 0.02, seed),
        Link::new(jitter, 0.02, !seed),
    );
    let capture = AudioFormat {
        rate: SAMPLE_RATE,
        channels: 2,
    };
    let w = std::f64::consts::TAU * TONE_HZ / f64::from(SAMPLE_RATE);
    let mut chunk = vec![0.0; FRAME_SAMPLES * channels];
    let mut buffer = vec![0.0; OUTPUT.rate as usize / 100 * 2];

    let end = Duration::from_secs(60);
    let (mut captured, mut pulls) = (0u32, 0u32);
    let mut lost = HashSet::new();
    let mut at_warm_up = None;
    let mut first_after_warm_up = None;
    let mut output = Vec::new();
    let (mut worst_error, mut correction_sum, mut corrections) = (0.0f64, 0.0, 0);
    loop {
        // The source captures frame `captured` at `captured * 10 ms` of its
        // own clock.
        let capture_at = (FRAME * captured).div_f64(speed);
        let pull_at = FRAME * pulls;
        let now = [capture_at, pull_at, down.next(), up.next()]
            .into_iter()
            .min()
            .unwrap();
        if now > end {
            break;
        }
        if now == capture_at {
            for (n, sample) in chunk.chunks_exact_mut(channels).enumerate() {
                let i = captured as usize * FRAME_SAMPLES + n;
                sample.fill((0.5 * (w * i as f64).sin()) as f32);
            }
            let source_now = now.mul_f64(speed);
            for datagram in sender.push(source_now, capture, &chunk, 1200) {
                if down.send(now, datagram) {
                    lost.insert(captured);
                }
            }
            if now >= warm_up && first_after_warm_up.is_none() {
                first_after_warm_up = Some(captured);
            }
            captured += 1;
        } else if now == pull_at {
            mixer.fill(now, OUTPUT, &mut buffer);
            if pulls % (FEEDBACK_INTERVAL.as_millis() as u32 / 10) == 0
                && let Some(feedback) = mixer.feedback(TRACK)
            {
                up.send(now, AudioDatagram::Feedback(feedback).encode());
            }
            pulls += 1;
            if now < warm_up {
                continue;
            }
            let stats = mixer.stats(TRACK).unwrap();
            at_warm_up.get_or_insert(stats.jitter);
            let delay = stats.delay.unwrap().as_secs_f64();
            worst_error = worst_error.max((delay - stats.target.as_secs_f64()).abs());
            correction_sum += f64::from(stats.correction_ppm);
            corrections += 1;
            output.extend(buffer.iter().step_by(2));
        } else if let Some(datagram) = down.arrived(now) {
            match AudioDatagram::parse(&datagram).unwrap() {
                AudioDatagram::Frames {
                    seq,
                    current,
                    previous,
                } => mixer.arrive(TRACK, now, seq, current, previous),
                other => panic!("{other:?}"),
            }
        } else if let Some(datagram) = up.arrived(now) {
            match AudioDatagram::parse(&datagram).unwrap() {
                AudioDatagram::Feedback(feedback) => sender.feedback(now.mul_f64(speed), feedback),
                other => panic!("{other:?}"),
            }
        }
    }
    assert!(!sender.stats().paused);

    let stats = mixer.stats(TRACK).unwrap();
    let before = at_warm_up.unwrap();
    // Frames played after the warm-up, give or take the buffer.
    let first = first_after_warm_up.unwrap();
    let both_lost = (first..captured - 5)
        .filter(|k| lost.contains(k) && lost.contains(&(k + 1)))
        .count() as u32;
    // Every tenth 100 ms window, each with its own frequency: the correction
    // moves the pitch by a few hundred ppm, which is not noise.
    let window = OUTPUT.rate as usize / 10;
    let mut snrs: Vec<f64> = (output.chunks_exact(window).step_by(10))
        .map(|w| sine_snr_db(w, sine_cycles(w, TONE_HZ * speed / f64::from(OUTPUT.rate))))
        .collect();
    snrs.sort_by(f64::total_cmp);
    let cycles = sine_cycles(
        &output[..OUTPUT.rate as usize],
        TONE_HZ / f64::from(OUTPUT.rate),
    );
    Report {
        worst_error: Duration::from_secs_f64(worst_error),
        correction_ppm: correction_sum / f64::from(corrections),
        concealed: stats.jitter.concealed - before.concealed,
        late: stats.jitter.late - before.late,
        dropped: stats.jitter.dropped - before.dropped,
        both_lost,
        snr_db: snrs[snrs.len() / 2],
        hz: cycles * f64::from(OUTPUT.rate),
    }
}

/// The loop has settled by then: within a millisecond after about 5 s.
const CONVERGED: Duration = Duration::from_secs(10);
/// Measured on 2026-12-20 over six seeds: at most 1.6 ms.
const MAX_ERROR: Duration = Duration::from_millis(3);

/// Measured on 2026-12-20 over six seeds, from 10 s on: the delay within
/// 0.8 to 1.6 ms of its target (about 29 ms), no late or dropped frame,
/// concealments at most one more than the frames whose two datagrams were
/// both lost, the mean correction within 18 ppm of the drift, a median SNR of
/// 43 dB (Opus alone at 128 kbit/s: 43 dB) and the tone at the source's
/// 1000 Hz within 0.25 Hz.
fn assert_followed(ppm: f64, seed: u64) {
    let r = run(ppm, true, seed, CONVERGED);
    let what = format!("{ppm} ppm");
    assert!(r.worst_error <= MAX_ERROR, "{what}: {:?}", r.worst_error);
    assert_eq!((r.late, r.dropped), (0, 0), "{what}");
    let extra = r.concealed.checked_sub(r.both_lost);
    assert!(
        extra.is_some_and(|e| e <= 2),
        "{what}: {} {}",
        r.concealed,
        r.both_lost
    );
    assert!(
        (r.correction_ppm - ppm).abs() < 30.0,
        "{what}: {}",
        r.correction_ppm
    );
    assert!(r.snr_db > 40.0, "{what}: {:.1} dB", r.snr_db);
    let hz = TONE_HZ * (1.0 + ppm * 1e-6);
    assert!((r.hz - hz).abs() < 0.5, "{what}: {} Hz", r.hz);
}

#[test]
fn the_listener_follows_a_fast_source() {
    assert_followed(200.0, 1);
}

#[test]
fn the_listener_follows_a_slow_source() {
    assert_followed(-200.0, 2);
}

/// What the tests above would see without the drift correction: the delay
/// grows by 200 ppm of the time, 11 ms by the end.
#[test]
fn without_compensation_the_delay_runs_away() {
    let r = run(200.0, false, 1, CONVERGED);
    assert!(r.worst_error > 3 * MAX_ERROR, "{:?}", r.worst_error);
}
