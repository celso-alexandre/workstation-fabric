//! An `AudioSender` and a `Mixer` joined by a simulated link in virtual time:
//! the source's clock runs fast or slow against the listener's, datagrams
//! are lost and delayed by seeded random amounts both ways, and the listener
//! plays as on a device: a [`Renderer`] tops up the ring every [`POLL`], and
//! the output takes 10 ms at a time from it. The same seed gives the same run.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{
    AudioConfig, AudioDatagram, AudioFormat, AudioSender, AudioSource, FEEDBACK_INTERVAL, FRAME,
    FRAME_SAMPLES, Mixer, POLL, PlayRing, Renderer, SAMPLE_RATE, sine_cycles, sine_snr_db,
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

/// What happens to the source at [`UPSET_AT`].
#[derive(Debug, Clone, Copy)]
enum Upset {
    None,
    /// Its capture gives nothing for this long, then goes on numbering where
    /// it stopped, as a capture that stalled and came back would.
    Gap(Duration),
    /// Its frame numbers jump by this much from then on.
    Jump(i32),
}

const UPSET_AT: Duration = Duration::from_secs(20);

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
    /// The last time after [`CONVERGED`] at which nothing played or the
    /// delay was more than a frame away from its target.
    last_off: Duration,
}

/// 60 s of a 1 kHz tone in stereo from a source whose clock is `ppm` fast,
/// through links with up to 20 ms of jitter and 2 % loss each way. Measures
/// from `warm_up` on.
fn run(ppm: f64, compensate: bool, seed: u64, warm_up: Duration, upset: Upset) -> Report {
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
    let mixer = Mutex::new(mixer);
    let ring = Arc::new(PlayRing::default());
    let mut renderer = Renderer::new(ring.clone());

    let end = Duration::from_secs(60);
    let (mut captured, mut polls) = (0u32, 0u32);
    // Frame times in which the capture gave nothing.
    let mut skipped = 0u32;
    let mut last_off = Duration::ZERO;
    let mut lost = HashSet::new();
    let mut at_warm_up = None;
    let mut first_after_warm_up = None;
    let mut output = Vec::new();
    let (mut worst_error, mut correction_sum, mut corrections) = (0.0f64, 0.0, 0);
    loop {
        // The source captures frame `captured` at `captured * 10 ms` of its
        // own clock.
        let capture_at = (FRAME * (captured + skipped)).div_f64(speed);
        let poll_at = POLL * polls;
        let now = [capture_at, poll_at, down.next(), up.next()]
            .into_iter()
            .min()
            .unwrap();
        if now > end {
            break;
        }
        if now == capture_at
            && let Upset::Gap(gap) = upset
            && (UPSET_AT..UPSET_AT + gap).contains(&now)
        {
            skipped += 1;
        } else if now == capture_at {
            for (n, sample) in chunk.chunks_exact_mut(channels).enumerate() {
                let i = captured as usize * FRAME_SAMPLES + n;
                sample.fill((0.5 * (w * i as f64).sin()) as f32);
            }
            let source_now = now.mul_f64(speed);
            for mut datagram in sender.push(source_now, capture, &chunk, 1200) {
                if let Upset::Jump(by) = upset
                    && now >= UPSET_AT
                {
                    datagram = jumped(&datagram, by);
                }
                if down.send(now, datagram) {
                    lost.insert(captured);
                }
            }
            if now >= warm_up && first_after_warm_up.is_none() {
                first_after_warm_up = Some(captured);
            }
            captured += 1;
        } else if now == poll_at {
            renderer.refill(now, &mixer);
            polls += 1;
            // The output calls every second time, just after a refill.
            if polls.is_multiple_of(2) {
                continue;
            }
            ring.play(OUTPUT, &mut buffer);
            let mixer = mixer.lock().unwrap();
            if now
                .as_millis()
                .is_multiple_of(FEEDBACK_INTERVAL.as_millis())
                && let Some(feedback) = mixer.feedback(TRACK)
            {
                up.send(now, AudioDatagram::Feedback(feedback).encode());
            }
            let stats = mixer.stats(TRACK).unwrap();
            let error = stats.delay.map(|d| d.abs_diff(stats.target));
            if now >= CONVERGED && error.is_none_or(|e| e > FRAME) {
                last_off = now;
            }
            if now < warm_up {
                continue;
            }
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
                } => {
                    let mut mixer = mixer.lock().unwrap();
                    mixer.arrive(TRACK, now, seq, current, previous);
                }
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

    let stats = mixer.lock().unwrap().stats(TRACK).unwrap();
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
    // The last second: after a disturbance the correction takes its time.
    let cycles = sine_cycles(
        &output[output.len() - OUTPUT.rate as usize..],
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
        last_off,
    }
}

/// The datagram with its frame number moved by `by`.
fn jumped(datagram: &[u8], by: i32) -> Vec<u8> {
    match AudioDatagram::parse(datagram).unwrap() {
        AudioDatagram::Frames {
            seq,
            current,
            previous,
        } => AudioDatagram::Frames {
            seq: seq.wrapping_add_signed(by),
            current,
            previous,
        }
        .encode(),
        other => panic!("{other:?}"),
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
    assert_settled(ppm, seed, Upset::None, CONVERGED);
}

/// The checks of [`assert_followed`] from `from` on; returns the report.
fn assert_settled(ppm: f64, seed: u64, upset: Upset, from: Duration) -> Report {
    let r = run(ppm, true, seed, from, upset);
    let what = format!("{ppm} ppm, {upset:?}");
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
    r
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
    let r = run(200.0, false, 1, CONVERGED, Upset::None);
    assert!(r.worst_error > 3 * MAX_ERROR, "{:?}", r.worst_error);
}

/// From a disturbance to the checks of [`assert_followed`]: within a frame
/// of the target in about a second, then the drift correction takes the
/// rest of a start's error, at most a frame, in a second or two.
const SETTLE: Duration = Duration::from_secs(3);

/// A capture that gives nothing for 500 ms and then numbers on where it
/// stopped: its frames are 490 ms behind what plays. The listener starts
/// again from them and is within a frame of its target within a second;
/// before, every frame stayed late until the drift correction's 0.5 % closed
/// the distance, minutes later.
#[test]
fn the_listener_recovers_from_a_gap_in_the_capture() {
    let gap = Duration::from_millis(500);
    let resumed = UPSET_AT + gap;
    let r = assert_settled(200.0, 3, Upset::Gap(gap), resumed + SETTLE);
    let recovered = r.last_off.saturating_sub(resumed);
    eprintln!("gap: back on the target {recovered:?} after the capture resumed");
    assert!(recovered < Duration::from_secs(1), "{recovered:?}");
}

/// Frame numbers that jump back or ahead by 1000 (10 s): played from the
/// new numbers on, within a second.
#[test]
fn the_listener_recovers_from_a_jump_of_the_numbering() {
    for by in [-1000, 1000] {
        let from = UPSET_AT + SETTLE;
        let r = assert_settled(-200.0, 4, Upset::Jump(by), from);
        let recovered = r.last_off.saturating_sub(UPSET_AT);
        eprintln!("jump by {by}: back on the target {recovered:?} after it");
        assert!(recovered < Duration::from_secs(1), "{by}: {recovered:?}");
    }
}
