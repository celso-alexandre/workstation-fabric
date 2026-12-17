//! Stream counters (D31). `Measured` holds differences between readings of
//! one clock on one machine, plus counts. `Estimated` holds what needs an
//! assumption.

use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The most recent samples of one duration.
#[derive(Debug, Clone, Default)]
pub struct Window(VecDeque<Duration>);

impl Window {
    /// Enough for a 99th percentile that is not the maximum.
    const SAMPLES: usize = 256;

    pub fn push(&mut self, sample: Duration) {
        if self.0.len() == Self::SAMPLES {
            self.0.pop_front();
        }
        self.0.push_back(sample);
    }

    /// All zero without samples.
    pub fn summary(&self) -> Summary {
        let mut sorted: Vec<Duration> = self.0.iter().copied().collect();
        sorted.sort_unstable();
        let Some(&max) = sorted.last() else {
            return Summary::default();
        };
        let nearest_rank = |percent: usize| sorted[(sorted.len() * percent).div_ceil(100) - 1];
        Summary {
            avg: sorted.iter().sum::<Duration>() / sorted.len() as u32,
            p50: nearest_rank(50),
            p99: nearest_rank(99),
            max,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub avg: Duration,
    pub p50: Duration,
    pub p99: Duration,
    pub max: Duration,
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ms (p99 {})", ms(self.avg), ms(self.p99))
    }
}

fn ms(d: Duration) -> String {
    format!("{:.1}", d.as_secs_f64() * 1000.0)
}

/// Minimum over the last 10 s, kept per second.
#[derive(Debug, Default)]
pub(super) struct SlidingMin(VecDeque<(u64, i64)>);

impl SlidingMin {
    /// Adds a sample and returns the minimum, the sample included.
    pub fn push(&mut self, now: Duration, value: i64) -> i64 {
        let second = now.as_secs();
        while self.0.front().is_some_and(|&(s, _)| s + 10 <= second) {
            self.0.pop_front();
        }
        match self.0.back_mut() {
            Some((s, min)) if *s == second => *min = value.min(*min),
            _ => self.0.push_back((second, value)),
        }
        self.0.iter().map(|&(_, min)| min).min().unwrap_or(value)
    }
}

/// The source's half of the measurements; sent to the viewer once a second.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceStats {
    /// Capture to encoded.
    pub encode: Summary,
    /// Encoded to its first packet sent. The rest of the sending time is part
    /// of `ReceiveStats::transfer`.
    pub queue: Summary,
    pub frames: u32,
    /// Packets sent again.
    pub resent: u32,
    /// Sent lately, resends and parity included.
    pub sent_kbps: u32,
    pub target_kbps: u32,
    /// Packets lost on the way, before recovery.
    pub loss_permille: u16,
    pub parity_permille: u16,
}

impl fmt::Display for SourceStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "measured:  {}\n           \
             capture to encoded {}, to first packet {}, {} frames sent, {} packets sent again",
            self.rates(),
            self.encode,
            self.queue,
            self.frames,
            self.resent,
        )
    }
}

impl SourceStats {
    fn rates(&self) -> String {
        let mbit = |kbps| f64::from(kbps) / 1000.0;
        let percent = |permille| f64::from(permille) / 10.0;
        format!(
            "{:.1} of {:.1} Mbit/s, loss {:.1} %, parity {:.1} %",
            mbit(self.sent_kbps),
            mbit(self.target_kbps),
            percent(self.loss_permille),
            percent(self.parity_permille),
        )
    }
}

/// The receiving part of the viewer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReceiveStats {
    /// First packet to complete frame.
    pub transfer: Summary,
    /// Frames handed to the decoder.
    pub delivered: u32,
    /// Frames given up or overtaken.
    pub dropped: u32,
    pub recovered_by_resend: u32,
    pub recovered_by_parity: u32,
}

/// Recorded by [`play`](super::play).
#[derive(Debug, Clone, Default)]
pub struct PlayStats {
    /// Complete to decoded, waiting for the decoder included.
    pub decode: Window,
    /// Decoded to presented, waiting for the presentation time included.
    pub present: Window,
    /// Between presented frames.
    pub interval: Window,
    pub shown: u32,
    /// Decoded but not shown, because the next frame was already due.
    pub skipped: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Measured {
    pub source: SourceStats,
    pub receive: ReceiveStats,
    pub decode: Summary,
    pub present: Summary,
    pub interval: Summary,
    pub shown: u32,
    pub skipped: u32,
    pub rtt: Duration,
}

/// Neither value is glass to glass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Estimated {
    /// One way, as half the round trip.
    pub network: Duration,
    /// Sum of the average measured stages plus `network`.
    pub capture_to_present: Duration,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamStats {
    pub measured: Measured,
    pub estimated: Estimated,
}

impl StreamStats {
    pub fn new(
        source: SourceStats,
        receive: ReceiveStats,
        play: &PlayStats,
        rtt: Duration,
    ) -> StreamStats {
        let measured = Measured {
            source,
            receive,
            decode: play.decode.summary(),
            present: play.present.summary(),
            interval: play.interval.summary(),
            shown: play.shown,
            skipped: play.skipped,
            rtt,
        };
        let network = rtt / 2;
        let stages = [
            source.encode,
            source.queue,
            receive.transfer,
            measured.decode,
            measured.present,
        ];
        // The peer's values may be anything.
        let sum = |sum: Duration, stage: &Summary| sum.saturating_add(stage.avg);
        StreamStats {
            measured,
            estimated: Estimated {
                network,
                capture_to_present: stages.iter().fold(network, sum),
            },
        }
    }
}

impl fmt::Display for StreamStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Measured {
            source, receive, ..
        } = &self.measured;
        let m = &self.measured;
        writeln!(
            f,
            "measured:  {}, round trip {} ms",
            source.rates(),
            ms(m.rtt),
        )?;
        writeln!(
            f,
            "           capture to encoded {}, to first packet {}, first packet to complete {}",
            source.encode, source.queue, receive.transfer,
        )?;
        writeln!(
            f,
            "           to decoded {}, to presented {}, between frames {}",
            m.decode, m.present, m.interval,
        )?;
        writeln!(
            f,
            "           frames: {} sent, {} received, {} shown, {} skipped, {} dropped, \
             {} recovered by resend, {} by parity",
            source.frames,
            receive.delivered,
            m.shown,
            m.skipped,
            receive.dropped,
            receive.recovered_by_resend,
            receive.recovered_by_parity,
        )?;
        write!(
            f,
            "estimated: network one way {} ms (half the round trip), capture to presented {} ms \
             (measured stages plus network, not glass to glass)",
            ms(self.estimated.network),
            ms(self.estimated.capture_to_present),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn millis(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn window_summarises_the_latest_samples() {
        let mut window = Window::default();
        assert_eq!(window.summary(), Summary::default());
        // The first 1000 are pushed out.
        (0..1000).for_each(|_| window.push(millis(5_000)));
        (1..=256).for_each(|n| window.push(millis(n)));
        let s = window.summary();
        assert_eq!(
            (s.p50, s.p99, s.max),
            (millis(128), millis(254), millis(256))
        );
        assert_eq!(s.avg, Duration::from_micros(128_500));
    }

    #[test]
    fn sliding_minimum_forgets_after_ten_seconds() {
        let mut min = SlidingMin::default();
        assert_eq!(min.push(millis(500), 7), 7);
        assert_eq!(min.push(millis(5_000), 20), 7);
        assert_eq!(min.push(millis(9_900), 30), 7);
        assert_eq!(min.push(millis(10_900), 30), 20);
    }

    #[test]
    fn estimates_are_separate_and_labelled() {
        let summary = |n| Summary {
            avg: millis(n),
            ..Summary::default()
        };
        let source = SourceStats {
            encode: summary(3),
            queue: summary(1),
            ..SourceStats::default()
        };
        let receive = ReceiveStats {
            transfer: summary(2),
            ..ReceiveStats::default()
        };
        let mut play = PlayStats::default();
        play.decode.push(millis(4));
        play.present.push(millis(5));
        // Between frames is not a stage of the pipeline.
        play.interval.push(millis(100));
        let stats = StreamStats::new(source, receive, &play, millis(6));
        assert_eq!(stats.estimated.network, millis(3));
        assert_eq!(stats.estimated.capture_to_present, millis(18));
        let text = stats.to_string();
        let (measured, estimated) = text.split_once("estimated:").unwrap();
        assert!(measured.starts_with("measured:") && measured.contains("round trip 6.0 ms"));
        assert!(estimated.contains("18.0 ms") && !measured.contains("18.0"));

        // Values from the peer cannot overflow the sum.
        let source = SourceStats {
            encode: Summary {
                avg: Duration::MAX,
                ..Summary::default()
            },
            ..source
        };
        let stats = StreamStats::new(source, receive, &play, millis(6));
        assert_eq!(stats.estimated.capture_to_present, Duration::MAX);
    }
}
