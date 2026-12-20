//! Keeps a capture continuous at its device's rate, the contract of
//! [`AudioHost::capture`](super::AudioHost::capture): the source numbers its
//! frames by the samples it captured, so a gap that is not filled makes every
//! later frame late at the listener. Devices go quiet (WASAPI loopback while
//! nothing plays) or skip (a discontinuity); this says how much silence stands
//! for what they did not deliver. No clock and no device here: the adapter
//! passes the time and the device's positions.

use std::time::Duration;

/// Made-up silence is at most this long at once, whatever a device reports.
const MAX_GAP: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct Gaps {
    rate: u32,
    period: Duration,
    /// How long the last packet lasts.
    span: Duration,
    /// When the device delivered, or silence was made up, last.
    last: Option<Duration>,
    /// Parts of a frame owed by earlier silence, in nanoseconds times the
    /// rate.
    carry: u128,
    /// Where the next packet should start on the device's position.
    next: Option<u64>,
    /// Frames of silence made up since the last packet.
    made_up: u64,
}

impl Gaps {
    /// For a device of `rate` frames per second that counts as quiet when it
    /// gives nothing for longer than `period`, or than two of its packets if
    /// they are longer: a device need not deliver on the watcher's beat.
    pub fn new(rate: u32, period: Duration) -> Gaps {
        Gaps {
            rate: rate.max(1),
            period,
            span: Duration::ZERO,
            last: None,
            carry: 0,
            next: None,
            made_up: 0,
        }
    }

    fn most(&self) -> u64 {
        (MAX_GAP.as_secs_f64() * f64::from(self.rate)) as u64
    }

    /// Nothing arrived by `now`. Returns the frames of silence to deliver:
    /// those of the time since the last delivery once the device counts as
    /// quiet, then those since the last call, else none.
    pub fn quiet(&mut self, now: Duration) -> usize {
        let last = *self.last.get_or_insert(now);
        let gap = now.saturating_sub(last);
        let quiet = match self.made_up {
            0 => self.period.max(self.span * 2),
            _ => Duration::ZERO,
        };
        if gap <= quiet {
            return 0;
        }
        self.last = Some(now);
        let owed = gap.min(MAX_GAP).as_nanos() * u128::from(self.rate) + self.carry;
        let frames = owed / 1_000_000_000;
        self.carry = owed % 1_000_000_000;
        self.made_up += frames as u64;
        frames as usize
    }

    /// A packet of `frames` that starts at `position` on the device's count
    /// (`None` where the device gives none) arrived at `now`. Returns the
    /// frames of silence to deliver before it: after a `discontinuity` that
    /// the device reports, what it skipped since the last packet, less the
    /// silence already made up meanwhile. Otherwise none: a device may count
    /// its position at another rate than it delivers.
    pub fn packet(
        &mut self,
        now: Duration,
        position: Option<u64>,
        frames: usize,
        discontinuity: bool,
    ) -> usize {
        self.last = Some(now);
        let nanos = (frames as u64).saturating_mul(1_000_000_000);
        self.span = Duration::from_nanos(nanos / u64::from(self.rate));
        let skipped = match (self.next, position) {
            (Some(next), Some(position)) if discontinuity => position.saturating_sub(next),
            _ => 0,
        };
        let silence = skipped.saturating_sub(self.made_up).min(self.most());
        self.next = position.map(|p| p.saturating_add(frames as u64));
        self.made_up = 0;
        silence as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_quiet_device_is_filled_at_its_rate() {
        let mut gaps = Gaps::new(48_000, ms(10));
        assert_eq!(gaps.packet(ms(0), None, 480, false), 0);
        // Within two of its packets nothing is owed.
        assert_eq!(gaps.quiet(ms(20)), 0);
        // Then the time since the last delivery, and from then on the time
        // since the last call.
        assert_eq!(gaps.quiet(ms(25)), 1200);
        assert_eq!(gaps.quiet(ms(30)), 240);
        assert_eq!(gaps.quiet(ms(45)), 720);
        // A minute of quiet in steps of 20 ms is a minute of silence.
        let mut total = 0;
        for step in 1..=3000 {
            total += gaps.quiet(ms(45 + 20 * step));
        }
        assert_eq!(total, 48_000 * 60);
        // At 44.1 kHz parts of frames carry over.
        let mut gaps = Gaps::new(44_100, ms(10));
        gaps.quiet(ms(0));
        let total: usize = (1..=100).map(|step| gaps.quiet(ms(11 * step))).sum();
        assert_eq!(total, 48_510, "1.1 s");
    }

    #[test]
    fn a_device_with_longer_packets_than_the_watch_is_not_quiet() {
        // PipeWire's default quantum: 1024 frames, every 21.3 ms, every other
        // one called back 5 ms late, watched every 20 ms for a minute.
        let mut gaps = Gaps::new(48_000, ms(20));
        let us = Duration::from_micros;
        let (mut n, mut last, mut tick, mut made_up) = (0u64, 0u64, 20_000u64, 0);
        while last < 60_000_000 {
            let packet = n * 21_333 + n % 2 * 5_000;
            if packet <= tick {
                gaps.packet(us(packet), None, 1024, false);
                (n, last) = (n + 1, packet);
            } else {
                made_up += gaps.quiet(us(tick));
                tick += 20_000;
            }
        }
        assert_eq!(made_up, 0);
        // When it stops, silence follows after two packets and then at the
        // pace of the watch.
        assert_eq!(gaps.quiet(us(last + 42_000)), 0);
        assert_eq!(gaps.quiet(us(last + 43_000)), 2064);
        assert_eq!(gaps.quiet(us(last + 63_000)), 960);
    }

    #[test]
    fn a_skip_of_the_device_is_filled_once() {
        let mut gaps = Gaps::new(48_000, ms(10));
        assert_eq!(gaps.packet(ms(0), Some(1000), 480, false), 0);
        // In step: nothing.
        assert_eq!(gaps.packet(ms(10), Some(1480), 480, true), 0);
        // 960 frames skipped: they come as silence before the packet, but
        // only where the device says that it skipped.
        assert_eq!(gaps.packet(ms(30), Some(2920), 480, true), 960);
        assert_eq!(gaps.packet(ms(40), Some(4000), 480, false), 0);
        assert_eq!(gaps.packet(ms(50), Some(4480), 480, false), 0);
        // Quiet for 40 ms, filled meanwhile; the device then says that its
        // count went on by as much: nothing more.
        assert_eq!(gaps.quiet(ms(90)), 1920);
        assert_eq!(gaps.packet(ms(91), Some(4960 + 1920), 480, true), 0);
        // A position that goes back fills nothing; one far ahead at most 2 s.
        assert_eq!(gaps.packet(ms(100), Some(10), 480, true), 0);
        assert_eq!(gaps.packet(ms(110), Some(u64::MAX / 2), 480, true), 96_000);
        // A device position at the end of its range does not overflow.
        assert_eq!(gaps.packet(ms(120), Some(u64::MAX - 10), 480, true), 96_000);
        assert_eq!(gaps.packet(ms(130), Some(u64::MAX), 480, true), 0);
    }
}
