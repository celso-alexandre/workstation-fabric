//! Send rate and parity ratio from the viewer's reports: cut on a standing
//! queue or heavy loss, grow slowly otherwise.

use std::collections::VecDeque;
use std::time::Duration;

use super::StreamConfig;

// Calibration knobs. All of them are reasoned, none is measured yet.

/// Lowest target: 2 Mbit/s repaints a page of text in about a second; 5 %
/// keeps the way back from the floor to the maximum within about 11 s.
const MIN_KBPS: f64 = 2_000.0;
const MIN_SHARE: f64 = 0.05;
/// A standing queue above this means that we send faster than the link takes:
/// longer than Wi-Fi's normal aggregation delay, shorter than a frame.
const QUEUE_LIMIT: Duration = Duration::from_millis(10);
/// How long it has to stand. A few frames, so one large frame is no reason.
const QUEUE_TIME: Duration = Duration::from_millis(100);
/// Below the delivered rate, so the queue drains.
const QUEUE_CUT: f64 = 0.85;
/// Loss that looks like congestion, and loss that forbids growth. Random
/// Wi-Fi loss stays below the first.
const LOSS_CUT: f64 = 0.10;
const LOSS_HOLD: f64 = 0.02;
/// Loss is judged over at least this much.
const LOSS_TIME: Duration = Duration::from_millis(200);
const LOSS_PACKETS: u64 = 50;
/// A cut needs this long (or two round trips) to show its effect.
const CUT_PAUSE: Duration = Duration::from_millis(200);
/// Growth per second: careful near the rate that was just too much, then
/// fast, so that a short disturbance does not blur the text for long.
const GROWTH: f64 = 1.08;
const GROWTH_CALM: f64 = 1.5;
/// Time without a cut until the fast growth.
const CALM: Duration = Duration::from_secs(3);
/// Span over which sent and delivered rates are measured.
const RATE_TIME: Duration = Duration::from_millis(200);

/// Parity: none for rare losses, else three times the loss, because a
/// frame's losses vary around the average.
const PARITY_LOSS: f64 = 0.002;
const PARITY_PER_LOSS: f64 = 3.0;
const PARITY_MIN: f64 = 0.05;
const PARITY_MAX: f64 = 0.30;
const PARITY_DECAY: Duration = Duration::from_secs(5);
/// Weight of the latest loss figure in the smoothed one.
const LOSS_WEIGHT: f64 = 0.3;

/// One report of the viewer, as differences and totals.
#[derive(Debug, Clone, Copy)]
pub(super) struct Sample {
    pub now: Duration,
    pub rtt: Duration,
    /// Smallest queueing delay since the last report; `None` if nothing
    /// arrived.
    pub queue: Option<Duration>,
    /// Packets that should have arrived since the last report, and that did.
    pub expected: u32,
    pub received: u32,
    /// Total bytes sent and delivered so far.
    pub sent: u64,
    pub delivered: u64,
}

#[derive(Debug)]
pub(super) struct RateController {
    min: f64,
    max: f64,
    target: f64,
    frame_interval: Duration,
    rtt: Duration,
    /// Time and total bytes sent and delivered at the recent reports.
    totals: VecDeque<(Duration, u64, u64)>,
    sent_kbps: f64,
    queue_since: Option<Duration>,
    last_cut: Duration,
    next_cut: Duration,
    loss_since: Duration,
    expected: u64,
    received: u64,
    /// Over the last window, and smoothed.
    loss: f64,
    smoothed: f64,
    last_loss: Duration,
}

impl RateController {
    pub fn new(config: &StreamConfig) -> RateController {
        let max = f64::from(config.max_bitrate_kbps);
        RateController {
            min: MIN_KBPS.max(max * MIN_SHARE).min(max),
            max,
            target: max / 2.0,
            frame_interval: config.mode.frame_interval(),
            rtt: Duration::ZERO,
            totals: VecDeque::new(),
            sent_kbps: 0.0,
            queue_since: None,
            last_cut: Duration::ZERO,
            next_cut: Duration::ZERO,
            loss_since: Duration::ZERO,
            expected: 0,
            received: 0,
            loss: 0.0,
            smoothed: 0.0,
            last_loss: Duration::ZERO,
        }
    }

    /// Everything sent, parity included.
    pub fn target_kbps(&self) -> f64 {
        self.target
    }

    pub fn sent_kbps(&self) -> f64 {
        self.sent_kbps
    }

    pub fn smoothed_loss(&self) -> f64 {
        self.smoothed
    }

    /// Parity shards per data shard.
    pub fn parity(&self) -> f64 {
        // A resend arrives well within the frame interval.
        let resends_do = self.rtt < self.frame_interval / 4 && self.smoothed < LOSS_HOLD;
        if self.smoothed < PARITY_LOSS || resends_do {
            return 0.0;
        }
        (self.smoothed * PARITY_PER_LOSS).clamp(PARITY_MIN, PARITY_MAX)
    }

    pub fn report(&mut self, s: &Sample) {
        self.rtt = s.rtt;
        let elapsed = self
            .totals
            .back()
            .map_or(Duration::ZERO, |t| s.now.saturating_sub(t.0));
        self.totals.push_back((s.now, s.sent, s.delivered));
        while self.totals.len() > 2 && self.totals[1].0 + RATE_TIME <= s.now {
            self.totals.pop_front();
        }
        self.judge_loss(s);
        match s.queue {
            Some(queue) if queue > QUEUE_LIMIT => {
                self.queue_since.get_or_insert(s.now);
            }
            Some(_) => self.queue_since = None,
            None => {}
        }

        let (since, sent, delivered) = self.totals[0];
        let span = s.now.saturating_sub(since).as_secs_f64();
        if span < QUEUE_TIME.as_secs_f64() {
            return;
        }
        let kbps = |bytes: u64| bytes as f64 * 8.0 / 1000.0 / span;
        self.sent_kbps = kbps(s.sent - sent);
        let delivered_kbps = kbps(s.delivered.saturating_sub(delivered));
        if let Some(since) = self.queue_since {
            // Heartbeats and small updates do not fill a queue: it is other
            // traffic, or Wi-Fi saving power, and a cut would not drain it.
            let ours = self.sent_kbps >= self.min;
            if ours && s.now >= since + QUEUE_TIME {
                self.cut(s, QUEUE_CUT * self.target.min(delivered_kbps));
            }
        } else if self.loss < LOSS_HOLD && self.sent_kbps >= self.target / 2.0 {
            let growth = match s.now >= self.last_cut + CALM {
                true => GROWTH_CALM,
                false => GROWTH,
            };
            self.target = (self.target * growth.powf(elapsed.as_secs_f64())).min(self.max);
        }
    }

    fn judge_loss(&mut self, s: &Sample) {
        self.expected += u64::from(s.expected);
        self.received += u64::from(s.received);
        if s.now >= self.loss_since + LOSS_TIME && self.expected >= LOSS_PACKETS {
            self.loss = (1.0 - self.received as f64 / self.expected as f64).max(0.0);
            self.smoothed += (self.loss - self.smoothed) * LOSS_WEIGHT;
            (self.loss_since, self.expected, self.received) = (s.now, 0, 0);
            if self.loss > 0.0 {
                self.last_loss = s.now;
            }
            if self.loss > LOSS_CUT {
                self.cut(s, self.target * (1.0 - self.loss / 2.0));
            }
        }
        if s.now >= self.last_loss + PARITY_DECAY {
            self.smoothed = 0.0;
        }
    }

    fn cut(&mut self, s: &Sample, target: f64) {
        if s.now >= self.next_cut {
            self.target = target.max(self.min);
            self.last_cut = s.now;
            self.next_cut = s.now + CUT_PAUSE.max(s.rtt * 2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::{Chroma, Codec, DisplayMode};

    const MAX: u32 = 100_000;
    const SLOW: Duration = Duration::from_millis(30);
    const FAST: Duration = Duration::from_millis(1);

    /// Feeds reports every 20 ms.
    struct Feed {
        rate: RateController,
        s: Sample,
    }

    impl Feed {
        fn new() -> Feed {
            Feed {
                rate: RateController::new(&StreamConfig {
                    codec: Codec::Synthetic,
                    chroma: Chroma::Yuv420,
                    mode: DisplayMode {
                        width: 1920,
                        height: 1080,
                        refresh_mhz: 60_000,
                        scale_milli: 1000,
                    },
                    max_bitrate_kbps: MAX,
                }),
                s: Sample {
                    now: Duration::ZERO,
                    rtt: FAST,
                    queue: None,
                    expected: 0,
                    received: 0,
                    sent: 0,
                    delivered: 0,
                },
            }
        }

        /// `kbps` sent for `ms`, with a queueing delay and a loss ratio.
        fn run(&mut self, ms: u64, kbps: f64, queue_ms: u64, loss: f64) -> f64 {
            for _ in 0..ms / 20 {
                let bytes = kbps * 20.0 / 8.0;
                self.s.now += Duration::from_millis(20);
                self.s.queue = Some(Duration::from_millis(queue_ms));
                self.s.expected = 100;
                self.s.received = 100 - (loss * 100.0) as u32;
                self.s.sent += bytes as u64;
                self.s.delivered += (bytes * (1.0 - loss)) as u64;
                self.rate.report(&self.s);
            }
            self.rate.target_kbps()
        }
    }

    #[test]
    fn grows_only_while_the_target_is_used() {
        let mut f = Feed::new();
        assert_eq!(f.rate.target_kbps(), 50_000.0);
        // An idle display neither grows nor decays.
        assert_eq!(f.run(10_000, 5_000.0, 0, 0.0), 50_000.0);
        // Half a second of the fast growth; the sent rate lags a little.
        let grown = f.run(500, 50_000.0, 0, 0.0);
        assert!((57_000.0..62_000.0).contains(&grown), "{grown}");
        assert_eq!(f.run(20_000, 90_000.0, 0, 0.0), f64::from(MAX));
        // Careful right after a cut.
        let cut = f.run(220, 90_000.0, 30, 0.0);
        let grown = f.run(1_000, 90_000.0, 0, 0.0);
        assert!(grown > cut && grown < cut * 1.09, "{cut} to {grown}");
    }

    #[test]
    fn a_standing_queue_cuts_below_the_delivered_rate() {
        let mut f = Feed::new();
        f.run(400, 40_000.0, 0, 0.0);
        let before = f.rate.target_kbps();
        // One large frame queues for less than 100 ms.
        assert!(f.run(80, 40_000.0, 30, 0.0) >= before);
        f.run(100, 40_000.0, 0, 0.0);
        // The first cut, and no second one within 200 ms.
        let cut = f.run(220, 40_000.0, 30, 0.0);
        assert!((33_000.0..=34_100.0).contains(&cut), "{cut}");
        assert!(f.run(10_000, 40_000.0, 30, 0.0) >= 5_000.0);
    }

    #[test]
    fn delayed_heartbeats_do_not_cut() {
        let mut f = Feed::new();
        assert_eq!(f.run(5_000, 10.0, 40, 0.0), 50_000.0);
    }

    #[test]
    fn heavy_loss_cuts_and_moderate_loss_holds() {
        let mut f = Feed::new();
        let held = f.run(3_000, 50_000.0, 0, 0.05);
        assert!((49_000.0..=50_500.0).contains(&held), "{held}");
        // 1 - loss / 2 for each 200 ms window.
        let cut = f.run(200, 50_000.0, 0, 0.5);
        assert!(cut < held && cut > held * 0.7, "{cut}");
    }

    #[test]
    fn parity_follows_loss() {
        let mut f = Feed::new();
        f.s.rtt = SLOW;
        f.run(1_000, 50_000.0, 0, 0.0);
        assert_eq!(f.rate.parity(), 0.0);
        f.run(5_000, 50_000.0, 0, 0.01);
        assert_eq!(f.rate.parity(), 0.05);
        // Resends alone are enough on a short round trip.
        f.s.rtt = FAST;
        f.run(20, 50_000.0, 0, 0.01);
        assert_eq!(f.rate.parity(), 0.0);
        f.s.rtt = SLOW;
        f.run(5_000, 50_000.0, 0, 0.06);
        let parity = f.rate.parity();
        assert!((0.17..0.19).contains(&parity), "{parity}");
        f.run(5_000, 50_000.0, 0, 0.5);
        assert_eq!(f.rate.parity(), 0.30);
        f.run(5_300, 50_000.0, 0, 0.0);
        assert_eq!(f.rate.parity(), 0.0);
    }
}
