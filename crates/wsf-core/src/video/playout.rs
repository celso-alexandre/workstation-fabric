//! When to show a frame: late enough that jitter does not show, no later.

use std::time::Duration;

use super::stats::SlidingMin;

/// Moves a fast-rise, slow-decay average to about the 98th percentile of the
/// jitter (rise / (rise + decay)). Reasoned, not measured.
const RISE: f64 = 0.5;
const DECAY: f64 = 0.01;

#[derive(Debug)]
pub(super) struct Playout {
    /// Most delay added for smoothness: two frame intervals, in us.
    cap: f64,
    /// Smallest transit of the last 10 s, clock offset included.
    base: SlidingMin,
    jitter_us: f64,
}

impl Playout {
    pub fn new(frame_interval: Duration) -> Playout {
        Playout {
            cap: frame_interval.as_micros() as f64 * 2.0,
            base: SlidingMin::default(),
            jitter_us: 0.0,
        }
    }

    /// `capture` is on the source's clock, the rest on ours. Never before
    /// `now`, never more than two frame intervals after `completed`.
    pub fn present_at(
        &mut self,
        now: Duration,
        capture: Duration,
        completed: Duration,
    ) -> Duration {
        let capture = capture.as_micros() as i64;
        let transit = completed.as_micros() as i64 - capture;
        let base = self.base.push(completed, transit);
        let jitter = ((transit - base) as f64).min(self.cap);
        let weight = if jitter > self.jitter_us { RISE } else { DECAY };
        self.jitter_us += (jitter - self.jitter_us) * weight;
        let at = capture + base + self.jitter_us as i64;
        Duration::from_micros(at.max(0) as u64).max(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_micros(16_667);

    /// Presentation times of frames captured every interval whose transit is
    /// `transit_us(n)`; the source's clock runs 5 s behind ours.
    fn run(frames: u32, transit_us: impl Fn(u32) -> u64) -> Vec<(Duration, Duration)> {
        let mut playout = Playout::new(FRAME);
        (0..frames)
            .map(|n| {
                let capture = FRAME * n;
                let done = capture + Duration::from_secs(5) + Duration::from_micros(transit_us(n));
                (done, playout.present_at(done, capture, done))
            })
            .collect()
    }

    #[test]
    fn a_steady_link_adds_no_delay() {
        for (done, shown) in run(300, |_| 2_000) {
            assert_eq!(done, shown);
        }
    }

    #[test]
    fn jitter_is_absorbed() {
        // Every third frame is 6 ms late.
        let shown = run(600, |n| if n % 3 == 0 { 8_000 } else { 2_000 });
        for pair in shown[300..].windows(2) {
            let interval = pair[1].1 - pair[0].1;
            assert!(
                interval.abs_diff(FRAME) < Duration::from_millis(1),
                "{interval:?}"
            );
        }
    }

    #[test]
    fn added_delay_is_capped_and_decays() {
        // A 1 s outage, then a steady link again.
        let shown = run(900, |n| if n == 100 { 1_000_000 } else { 2_000 });
        for &(done, at) in &shown {
            assert!(at >= done && at - done <= FRAME * 2);
        }
        let (done, at) = shown[899];
        assert!(at - done < Duration::from_millis(1));
    }
}
