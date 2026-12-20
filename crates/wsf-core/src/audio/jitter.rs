//! The listener's jitter buffer (D49 point 4): frames by number, played one
//! after the other, with a delay that follows the lateness of recent
//! arrivals.
//!
//! Frame `n` leaves the source at `n * 10 ms` on the source's clock. Its
//! *lateness* is its arrival minus that, minus the smallest such difference of
//! the last 2 s, so a frame with the shortest trip of the window has lateness
//! 0. The *buffer delay* is how long such a frame waits until the output needs
//! it: the time now, minus the stream time that the output needs decoded now,
//! minus that smallest difference. A frame is late when its lateness exceeds
//! the delay. The delay does not jump with each arrival, so it can steer the
//! drift controller.
//!
//! The output needs more than what plays now: its next buffer and the
//! resampler's look-ahead. The caller says how far that reaches beyond the
//! audio already decoded, as `lead` in seconds (negative while decoded audio
//! waits).

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use super::FRAME;

/// Frames held at most: 2 s.
pub const MAX_HELD: usize = 200;
/// Arrivals that the target follows, in seconds.
const WINDOW: f64 = 2.0;
/// Bound on those arrivals, should a peer send faster than it should.
const MAX_ARRIVALS: usize = 2 * MAX_HELD;
/// Room above the 95th percentile of lateness: the output's own period and
/// the time to decode.
const MARGIN: f64 = 0.010;
const MIN_TARGET: f64 = 0.020;
const MAX_TARGET: f64 = 0.200;
/// A delay this far above the target drops whole frames.
const MAX_EXCESS: f64 = 0.100;
/// The target is computed again at most this often, in seconds: a peer that
/// sends fast must not make every datagram cost a sort.
const RETARGET: f64 = 0.100;
/// Frames out of line one after the other, about 300 ms of them: late, or
/// more than [`MAX_HELD`] ahead of the newest. Then the source's frames no
/// longer line up with what plays (a capture that paused, a jump of the
/// numbering), and the buffer starts again from them. A jitter spike makes
/// fewer late frames than that.
const LATE_RUN: usize = 30;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JitterStats {
    /// Frames received in time, once each.
    pub received: u32,
    /// Frames missing when they were due, played as concealment.
    pub concealed: u32,
    /// Frames that arrived after their time.
    pub late: u32,
    /// Frames dropped to bring the delay back to the target, or beyond the
    /// 2 s the buffer holds.
    pub dropped: u32,
}

/// What to play next.
#[derive(Debug, PartialEq, Eq)]
pub enum Playout {
    /// Silence: playing has not started.
    Wait,
    /// The packet of the next frame, `None` to conceal it.
    Frame(Option<Vec<u8>>),
}

#[derive(Debug, Default)]
pub struct JitterBuffer {
    frames: BTreeMap<u64, Vec<u8>>,
    /// The newest frame number seen, unwrapped.
    highest: Option<u64>,
    /// The first frame received: stream time 0.
    origin: u64,
    /// The next frame to play, once playing has started.
    next: Option<u64>,
    /// Arrival time and arrival minus send time of the last 2 s, in seconds.
    arrivals: VecDeque<(f64, f64)>,
    /// The smallest arrival minus send time of those.
    base: f64,
    target: f64,
    /// When the target was computed last, in seconds.
    retargeted: Option<f64>,
    /// Room to compute it in, kept between arrivals.
    lateness: Vec<f64>,
    /// Arrival time and arrival minus send time of the frames out of line
    /// one after the other, kept apart until they end or start the buffer
    /// again.
    run: Vec<(f64, f64)>,
    stats: JitterStats,
}

fn seconds(frames: i64) -> f64 {
    frames as f64 * FRAME.as_secs_f64()
}

impl JitterBuffer {
    pub fn new() -> JitterBuffer {
        JitterBuffer {
            target: MIN_TARGET,
            ..JitterBuffer::default()
        }
    }

    pub fn stats(&self) -> JitterStats {
        self.stats
    }

    /// The delay that the buffer steers to.
    pub fn target(&self) -> Duration {
        Duration::from_secs_f64(self.target)
    }

    /// The newest frame received, as on the wire.
    pub fn highest(&self) -> Option<u32> {
        self.highest.map(|h| h as u32)
    }

    /// The frame number `seq` unwrapped around the newest one seen.
    fn unwrap(&mut self, seq: u32) -> u64 {
        let ext = match self.highest {
            None => (1 << 32) + u64::from(seq),
            Some(h) => h.wrapping_add_signed(i64::from(seq.wrapping_sub(h as u32) as i32)),
        };
        if self.highest.is_none() {
            self.origin = ext;
        }
        ext
    }

    /// The packets of a datagram arrived: frame `seq`, and `seq - 1` if the
    /// datagram carries it.
    pub fn arrive(&mut self, now: Duration, seq: u32, current: &[u8], previous: Option<&[u8]>) {
        let now = now.as_secs_f64();
        let ext = self.unwrap(seq);
        let raw = now - seconds(ext as i64 - self.origin as i64);
        let late = self.next.is_some_and(|next| ext < next);
        let ahead = self.highest.is_some_and(|h| ext > h + MAX_HELD as u64);
        if late || ahead {
            if self.run.len() + 1 < LATE_RUN {
                self.run.push((now, raw));
                let counter = match late {
                    true => &mut self.stats.late,
                    false => &mut self.stats.dropped,
                };
                *counter = counter.saturating_add(1);
                return;
            }
            self.restart(now);
        } else {
            // A short run: its late frames tell how late the network gets.
            let base = self.base;
            let late = self.run.drain(..).filter(|(_, r)| *r >= base);
            self.arrivals.extend(late);
        }
        self.highest = self.highest.max(Some(ext));
        self.base = match self.arrivals.is_empty() {
            true => raw,
            false => self.base.min(raw),
        };
        self.arrivals.push_back((now, raw));
        while self
            .arrivals
            .front()
            .is_some_and(|(at, _)| *at < now - WINDOW)
            || self.arrivals.len() > MAX_ARRIVALS
        {
            self.arrivals.pop_front();
        }
        if self.retargeted.is_none_or(|at| now - at >= RETARGET) {
            self.retarget();
            self.retargeted = Some(now);
        }
        self.insert(ext, current, true);
        if let Some(previous) = previous {
            self.insert(ext - 1, previous, false);
        }
        while self.frames.len() > MAX_HELD {
            if let Some((dropped, _)) = self.frames.pop_first() {
                self.stats.dropped = self.stats.dropped.saturating_add(1);
                self.next = self.next.map(|next| next.max(dropped + 1));
            }
        }
    }

    /// The target: the 95th percentile of lateness plus a margin. No
    /// allocation once the room has grown.
    fn retarget(&mut self) {
        self.base = self.arrivals.iter().map(|a| a.1).fold(f64::MAX, f64::min);
        self.lateness.clear();
        let base = self.base;
        self.lateness
            .extend(self.arrivals.iter().map(|a| a.1 - base));
        let index = (self.lateness.len() as f64 * 0.95).ceil() as usize;
        let index = index.clamp(1, self.lateness.len()) - 1;
        let (_, p95, _) = self.lateness.select_nth_unstable_by(index, f64::total_cmp);
        self.target = (*p95 + MARGIN).clamp(MIN_TARGET, MAX_TARGET);
    }

    /// Starts again from the run of frames out of line: the frames held and
    /// the arrivals before it are forgotten, the run's arrivals set the
    /// timing, and playing starts once a frame waited for the target. The
    /// target and the counters stay. Frame numbers go on from the run's.
    fn restart(&mut self, now: f64) {
        self.frames.clear();
        self.arrivals.clear();
        self.arrivals.extend(self.run.drain(..));
        self.base = self.arrivals.iter().map(|a| a.1).fold(f64::MAX, f64::min);
        (self.highest, self.next) = (None, None);
        // The target stays until 100 ms of new arrivals can say better.
        self.retargeted = Some(now);
    }

    fn insert(&mut self, ext: u64, packet: &[u8], current: bool) {
        if self.next.is_some_and(|next| ext < next) {
            // A copy of a frame that played is expected; the frame itself is late.
            if current {
                self.stats.late = self.stats.late.saturating_add(1);
            }
            return;
        }
        if let std::collections::btree_map::Entry::Vacant(entry) = self.frames.entry(ext) {
            entry.insert(packet.to_vec());
            self.stats.received = self.stats.received.saturating_add(1);
        }
    }

    /// The delay if frame `next` were the next to decode.
    fn delay_at(&self, next: u64, now: Duration, lead: f64) -> f64 {
        let needed = seconds(next as i64 - self.origin as i64) + lead;
        now.as_secs_f64() - needed - self.base
    }

    /// The buffer delay in seconds; `None` before playing started.
    pub fn delay(&self, now: Duration, lead: f64) -> Option<f64> {
        Some(self.delay_at(self.next?, now, lead))
    }

    /// Drops whole frames while the delay is more than 100 ms above the
    /// target. Returns how many.
    pub fn trim(&mut self, now: Duration, lead: f64) -> u32 {
        let (Some(delay), Some(next)) = (self.delay(now, lead), self.next) else {
            return 0;
        };
        if delay <= self.target + MAX_EXCESS {
            return 0;
        }
        // A float beyond the range saturates.
        let drop = ((delay - self.target) / FRAME.as_secs_f64()) as u64;
        let next = next.saturating_add(drop);
        self.next = Some(next);
        self.frames = self.frames.split_off(&next);
        let drop = u32::try_from(drop).unwrap_or(u32::MAX);
        self.stats.dropped = self.stats.dropped.saturating_add(drop);
        drop
    }

    /// The next frame to decode. Playing starts once the delay of the first
    /// frame held reaches the target.
    pub fn next_frame(&mut self, now: Duration, lead: f64) -> Playout {
        let next = match self.next {
            Some(next) => next,
            None => {
                let Some(&first) = self.frames.keys().next() else {
                    return Playout::Wait;
                };
                if self.delay_at(first, now, lead) < self.target {
                    return Playout::Wait;
                }
                first
            }
        };
        self.next = Some(next + 1);
        let packet = self.frames.remove(&next);
        if packet.is_none() {
            self.stats.concealed = self.stats.concealed.saturating_add(1);
        }
        Playout::Frame(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::mix;

    fn ms(n: f64) -> Duration {
        Duration::from_secs_f64(n / 1000.0)
    }

    /// Frame `n`'s packet is `[n as u8]`.
    fn arrive(buffer: &mut JitterBuffer, at_ms: f64, seq: u32, with_previous: bool) {
        let previous = [seq.wrapping_sub(1) as u8];
        let previous = with_previous.then_some(&previous[..]);
        buffer.arrive(ms(at_ms), seq, &[seq as u8], previous);
    }

    fn play(buffer: &mut JitterBuffer, at_ms: f64) -> Option<u8> {
        match buffer.next_frame(ms(at_ms), 0.0) {
            Playout::Frame(packet) => packet.map(|p| p[0]),
            Playout::Wait => panic!("not started at {at_ms} ms"),
        }
    }

    #[test]
    fn frames_play_in_order_once_and_late_ones_are_dropped() {
        let mut buffer = JitterBuffer::new();
        // Out of order, a duplicate, near the top of the number range.
        let start = u32::MAX - 2;
        for (at, seq) in [(0.0, 1), (1.0, 0), (2.0, 1)] {
            arrive(&mut buffer, at, start.wrapping_add(seq), false);
        }
        // Not before the first frame held waited for the target delay.
        assert_eq!(buffer.next_frame(ms(2.0), 0.0), Playout::Wait);
        for (at, seq) in [(20.0, 3), (21.0, 2)] {
            arrive(&mut buffer, at, start.wrapping_add(seq), false);
        }
        assert_eq!(buffer.stats().received, 4);
        let played: Vec<_> = (0..4)
            .map(|i| play(&mut buffer, 21.0 + f64::from(i)))
            .collect();
        let wanted: Vec<_> = (0..4).map(|i| Some(start.wrapping_add(i) as u8)).collect();
        assert_eq!(played, wanted);
        // The next frame is missing when due; it arrives afterwards and is late.
        assert_eq!(play(&mut buffer, 25.0), None);
        arrive(&mut buffer, 26.0, start.wrapping_add(4), false);
        // Its copy in the next datagram is not counted again.
        arrive(&mut buffer, 27.0, start.wrapping_add(5), true);
        assert_eq!(play(&mut buffer, 28.0), Some(start.wrapping_add(5) as u8));
        let stats = buffer.stats();
        assert_eq!((stats.concealed, stats.late, stats.received), (1, 1, 5));
        assert_eq!(buffer.highest(), Some(start.wrapping_add(5)));
    }

    #[test]
    fn the_copy_of_a_lost_frame_fills_its_place() {
        let mut buffer = JitterBuffer::new();
        arrive(&mut buffer, 0.0, 10, false);
        // 11 is lost; 12 carries it.
        arrive(&mut buffer, 20.0, 12, true);
        let played: Vec<_> = (0..3).map(|i| play(&mut buffer, 20.0 + i as f64)).collect();
        assert_eq!(played, [Some(10), Some(11), Some(12)]);
        assert_eq!(buffer.stats().concealed, 0);
    }

    #[test]
    fn the_buffer_is_bounded_and_trimmed_back_to_the_target() {
        let mut buffer = JitterBuffer::new();
        // Nothing plays: at most 2 s are kept.
        for seq in 0..300u32 {
            arrive(&mut buffer, f64::from(seq) * 10.0, seq, seq > 0);
        }
        assert_eq!(buffer.frames.len(), MAX_HELD);
        assert_eq!(buffer.stats().dropped, 100);
        // Playing starts 3 s late, with the oldest frame held.
        assert_eq!(play(&mut buffer, 3000.0), Some(100));
        let target = buffer.target().as_secs_f64();
        // Frame 100 waited 2 s; 101 is next.
        let delay = buffer.delay(ms(3000.0), 0.0).unwrap();
        assert!((delay - 1.99).abs() < 1e-9, "{delay}");
        let dropped = buffer.trim(ms(3000.0), 0.0);
        let delay = buffer.delay(ms(3000.0), 0.0).unwrap();
        assert!(
            delay >= target && delay <= target + 0.010 + 1e-9,
            "{delay} {target}"
        );
        assert_eq!(buffer.stats().dropped, 100 + dropped);
        assert_eq!(play(&mut buffer, 3000.0), Some((101 + dropped) as u8));
        // Within 100 ms of the target nothing is dropped.
        assert_eq!(buffer.trim(ms(3000.0 + 50.0), 0.0), 0);
    }

    /// A damaged or hostile number far ahead must not throw away what plays.
    #[test]
    fn one_frame_far_ahead_changes_nothing() {
        let mut buffer = JitterBuffer::new();
        for seq in 0..3u32 {
            arrive(&mut buffer, f64::from(seq) * 10.0, seq, seq > 0);
        }
        assert_eq!(play(&mut buffer, 25.0), Some(0));
        arrive(&mut buffer, 26.0, 100_000, true);
        let mut played = Vec::new();
        for seq in 3..8u32 {
            let at = f64::from(seq) * 10.0;
            arrive(&mut buffer, at, seq, true);
            assert_eq!(buffer.trim(ms(at + 5.0), 0.0), 0);
            played.push(play(&mut buffer, at + 5.0));
        }
        assert_eq!(played, [1, 2, 3, 4, 5].map(Some));
        let stats = buffer.stats();
        assert_eq!((stats.dropped, stats.late, stats.concealed), (1, 0, 0));
    }

    /// Delays of 1 ms plus up to `jitter_ms`, uniformly: the target is their
    /// 95th percentile plus 10 ms, within the clamp.
    fn target_after(jitter_ms: f64) -> f64 {
        let mut buffer = JitterBuffer::new();
        for seq in 0..1000u32 {
            let late = (mix(u64::from(seq)) % 1000) as f64 / 1000.0 * jitter_ms;
            arrive(&mut buffer, f64::from(seq) * 10.0 + 1.0 + late, seq, true);
        }
        buffer.target().as_secs_f64() * 1000.0
    }

    #[test]
    fn the_target_follows_the_lateness() {
        let target = target_after(20.0);
        assert!((target - 29.0).abs() < 1.0, "{target}");
        let target = target_after(60.0);
        assert!((target - 67.0).abs() < 3.0, "{target}");
        assert_eq!(target_after(0.0), 20.0);
        assert_eq!(target_after(1000.0), 200.0);
    }
}
