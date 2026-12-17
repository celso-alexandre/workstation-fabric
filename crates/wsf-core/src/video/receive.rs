//! The viewer's side of a stream: reassembly, requests for missing packets,
//! delivery order, giving up on frames and the reports to the source.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use super::packet::{self, Feedback, MAX_FRAME_BYTES, MediaHeader, Nack, VideoHeader};
use super::playout::Playout;
use super::stats::{ReceiveStats, SlidingMin, Window};
use super::{DisplayMode, EncodedFrame};
use crate::protocol::seq_newer;
use crate::{Error, Result};

/// Frames in reassembly, and the memory they may hold.
const MAX_FRAMES: u32 = 64;
pub(super) const MAX_BYTES: usize = 4 * MAX_FRAME_BYTES;
/// Charged per stored shard for its bookkeeping, so tiny shards count.
const SHARD_OVERHEAD: usize = 64;
/// Delivered frames that a later frame may still predict from: 17 s at
/// 60 fps, because a long-term reference can be old.
pub(super) const REFERENCES: usize = 1024;

const REPORT_INTERVAL: Duration = Duration::from_millis(20);
const REPORT_MIN_GAP: Duration = Duration::from_millis(1);
/// A shard is missing when one this much later has arrived; less is
/// reordering.
const REORDER: u16 = 3;
/// A frame whose packets stop for this long has lost its tail.
const SILENCE: Duration = Duration::from_millis(3);
/// Ranges in one report. More would not fit a datagram.
const MAX_NACK_RANGES: usize = 200;

/// How a frame with lost packets was completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    None,
    Resend,
    Parity,
}

/// A frame for the decoder. Times are on the viewer's stream clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyFrame {
    /// Its `capture` is on the source's clock.
    pub frame: EncodedFrame,
    pub present_at: Duration,
    pub first_packet: Duration,
    pub completed: Duration,
    pub recovered: Recovery,
}

/// Data shards `start..end` that have not arrived, and when they were last
/// asked for.
#[derive(Debug, Clone, Copy)]
struct Gap {
    start: u16,
    end: u16,
    asked: Option<Duration>,
}

/// A frame with some of its packets.
#[derive(Debug)]
struct Partial {
    /// The fields common to all its packets.
    header: VideoHeader,
    shards: BTreeMap<u16, Vec<u8>>,
    /// Ascending; at most one more than the packets that arrived.
    gaps: Vec<Gap>,
    /// Highest shard that arrived; a frame's shards are first sent in order.
    highest: u16,
    bytes: usize,
    first_packet: Duration,
    last_packet: Duration,
}

impl Partial {
    /// Stores a shard. Returns whether the frame can be completed now.
    fn add(&mut self, now: Duration, shard: u16, payload: &[u8]) -> bool {
        if self.shards.contains_key(&shard) {
            return false;
        }
        self.shards.insert(shard, payload.to_vec());
        self.bytes += payload.len() + SHARD_OVERHEAD;
        self.highest = self.highest.max(shard);
        self.last_packet = now;
        let hit = |g: &Gap| (g.start..g.end).contains(&shard);
        if let Some(i) = self.gaps.iter().position(hit) {
            let gap = self.gaps[i];
            let before = Gap { end: shard, ..gap };
            let after = Gap {
                start: shard + 1,
                ..gap
            };
            let rest = [before, after].into_iter().filter(|g| g.start < g.end);
            self.gaps.splice(i..=i, rest);
        }
        self.shards.len() >= self.header.data()
    }

    /// Data shards before this index should have arrived by `now`, and no
    /// parity still to come can replace those that did not. `sent`: the whole
    /// frame is known to have been sent.
    fn overdue(&self, now: Duration, sent: bool) -> u16 {
        let data = self.header.data() as u16;
        if sent || now >= self.last_packet + SILENCE {
            return data;
        }
        let end = self.highest.saturating_sub(REORDER - 1).min(data);
        let missing: usize = self
            .gaps
            .iter()
            .map(|g| usize::from(g.end.min(end).saturating_sub(g.start)))
            .sum();
        let parity_here = self.shards.range(data..).count();
        let parity_to_come = self.header.total() - 1 - usize::from(self.highest.max(data - 1));
        if missing > parity_here + parity_to_come {
            end
        } else {
            0
        }
    }

    /// The overdue shards to ask for now, marked as asked.
    fn ask(&mut self, now: Duration, sent: bool, repeat: Duration) -> Vec<(u16, u16)> {
        let end = self.overdue(now, sent);
        let mut ranges = Vec::new();
        let mut i = 0;
        while i < self.gaps.len() && self.gaps[i].start < end && ranges.len() < MAX_NACK_RANGES {
            let gap = self.gaps[i];
            if gap.asked.is_none_or(|at| now >= at + repeat) {
                let split = gap.end.min(end);
                ranges.push((gap.start, split - gap.start));
                self.gaps[i].asked = Some(now);
                self.gaps[i].end = split;
                if split < gap.end {
                    let later = Gap {
                        start: split,
                        ..gap
                    };
                    self.gaps.insert(i + 1, later);
                }
            }
            i += 1;
        }
        ranges
    }

    /// When [`ask`](Partial::ask) has something to ask for next.
    fn next_ask(&self, now: Duration, sent: bool, repeat: Duration) -> Duration {
        let end = self.overdue(now, sent);
        let due = |gap: &Gap| match gap.asked {
            _ if gap.start >= end => self.last_packet + SILENCE,
            Some(at) => at + repeat,
            None => now,
        };
        self.gaps.iter().map(due).min().unwrap_or(Duration::MAX)
    }
}

#[derive(Debug)]
struct Complete {
    header: VideoHeader,
    data: Vec<u8>,
    first_packet: Duration,
    completed: Duration,
    recovered: Recovery,
}

#[derive(Debug, Default)]
enum State {
    /// Known only from later packets.
    #[default]
    Missing,
    Partial(Partial),
    Complete(Complete),
    /// Given up, or depends on such a frame.
    Dead,
}

#[derive(Debug, Default)]
struct Slot {
    state: State,
    /// When the whole frame was last asked for.
    asked: Option<Duration>,
    /// When packets of it were first known to be missing.
    missing_since: Option<Duration>,
}

impl Slot {
    fn reference(&self) -> Option<u32> {
        match &self.state {
            State::Partial(p) => p.header.reference,
            State::Complete(c) => c.header.reference,
            State::Missing | State::Dead => None,
        }
    }

    fn bytes(&self) -> usize {
        match &self.state {
            State::Partial(p) => p.bytes,
            State::Complete(c) => c.data.len(),
            State::Missing | State::Dead => 0,
        }
    }
}

/// Turns datagrams into frames for the decoder and reports to the source.
/// After every datagram, and at [`deadline`](Receiver::deadline), call
/// [`poll`](Receiver::poll) until it returns `None`, then
/// [`feedback`](Receiver::feedback).
#[derive(Debug)]
pub struct Receiver {
    frame_interval: Duration,
    rtt: Duration,
    /// Frame number of `slots[0]`. Everything older is settled.
    base: u32,
    slots: VecDeque<Slot>,
    /// Every frame before this one has been sent completely.
    sent_end: u32,
    /// Recently delivered frames, ascending.
    delivered: VecDeque<u32>,
    last_keyframe: Option<u32>,
    /// The newest frame given up, until a later one is delivered.
    lost: Option<u32>,
    playout: Playout,

    reported: Option<Duration>,
    report: u32,
    highest_seq: Option<u32>,
    received: u32,
    bytes: u64,
    /// Arrival minus send time of the first datagram, wrapping.
    offset: Option<u32>,
    /// Smallest offset of the last 10 s, relative to `offset`.
    empty_queue: SlidingMin,
    /// Smallest queueing delay since the last report, in us.
    queue_us: Option<i64>,

    transfer: Window,
    stats: ReceiveStats,
}

impl Receiver {
    pub fn new(mode: &DisplayMode) -> Receiver {
        Receiver {
            frame_interval: mode.frame_interval(),
            rtt: Duration::ZERO,
            base: 0,
            slots: VecDeque::new(),
            sent_end: 0,
            delivered: VecDeque::new(),
            last_keyframe: None,
            lost: None,
            playout: Playout::new(mode.frame_interval()),
            reported: None,
            report: 0,
            highest_seq: None,
            received: 0,
            bytes: 0,
            offset: None,
            empty_queue: SlidingMin::default(),
            queue_us: None,
            transfer: Window::default(),
            stats: ReceiveStats::default(),
        }
    }

    /// Takes a media datagram. An error means that it was malformed and has
    /// been dropped.
    pub fn datagram(&mut self, now: Duration, datagram: &[u8]) -> Result<()> {
        let (header, payload) = packet::decode(datagram)?;
        let (seq, sent_us) = match &header {
            MediaHeader::Video(h) => (h.seq, h.sent_us),
            MediaHeader::Idle { seq, sent_us, .. } => (*seq, *sent_us),
        };
        self.received = self.received.wrapping_add(1);
        self.bytes += datagram.len() as u64;
        if seq_newer(seq, self.highest_seq) {
            self.highest_seq = Some(seq);
        }
        let offset = (now.as_micros() as u32).wrapping_sub(sent_us);
        let relative = offset.wrapping_sub(*self.offset.get_or_insert(offset)) as i32;
        let queue = i64::from(relative) - self.empty_queue.push(now, relative.into());
        self.queue_us = Some(self.queue_us.map_or(queue, |q| q.min(queue)));
        match header {
            MediaHeader::Video(header) => self.video(now, &header, payload)?,
            MediaHeader::Idle { frame, .. } => {
                if let Some(frame) = frame {
                    self.sent_before(now, frame + 1);
                }
            }
        }
        Ok(())
    }

    fn video(&mut self, now: Duration, header: &VideoHeader, payload: &[u8]) -> Result<()> {
        if header.frame < self.base {
            return Ok(());
        }
        self.sent_before(now, header.frame);
        self.reach(header.frame + 1);
        let slot = &mut self.slots[(header.frame - self.base) as usize];
        if matches!(slot.state, State::Missing) {
            slot.state = State::Partial(Partial {
                header: header.common(),
                shards: BTreeMap::new(),
                gaps: vec![Gap {
                    start: 0,
                    end: header.data() as u16,
                    asked: slot.asked,
                }],
                highest: 0,
                bytes: 0,
                first_packet: now,
                last_packet: now,
            });
        }
        let State::Partial(partial) = &mut slot.state else {
            return Ok(());
        };
        if partial.header != header.common() {
            return Err(Error::Protocol(
                "packets of one frame disagree about it".into(),
            ));
        }
        if partial.add(now, header.shard, payload) {
            let recovered = if !partial.gaps.is_empty() {
                Recovery::Parity
            } else if slot.missing_since.is_some() {
                Recovery::Resend
            } else {
                Recovery::None
            };
            slot.state = State::Complete(Complete {
                data: packet::join(header, &partial.shards)?,
                header: partial.header,
                first_packet: partial.first_packet,
                completed: now,
                recovered,
            });
        }
        while self.held_bytes() > MAX_BYTES {
            self.drop_oldest(1);
        }
        Ok(())
    }

    /// Memory held by frames not delivered yet.
    pub(super) fn held_bytes(&self) -> usize {
        self.slots.iter().map(Slot::bytes).sum()
    }

    /// Every frame before `end` has been sent completely: what has not
    /// arrived of them is missing.
    fn sent_before(&mut self, now: Duration, end: u32) {
        if end <= self.sent_end.max(self.base) {
            return;
        }
        self.reach(end);
        let known = self.sent_end.saturating_sub(self.base) as usize;
        for slot in self.slots.range_mut(known..(end - self.base) as usize) {
            slot.missing_since.get_or_insert(now);
        }
        self.sent_end = end;
    }

    /// Makes slots for the frames before `end`, dropping the oldest ones when
    /// there would be too many.
    fn reach(&mut self, end: u32) {
        let first = end.saturating_sub(MAX_FRAMES);
        if first > self.base {
            self.drop_oldest(first - self.base);
        }
        while self.base + (self.slots.len() as u32) < end {
            self.slots.push_back(Slot::default());
        }
    }

    /// Gives up on the `count` oldest frames, known or not.
    fn drop_oldest(&mut self, count: u32) {
        self.slots.drain(..self.slots.len().min(count as usize));
        self.base += count;
        self.stats.dropped = self.stats.dropped.saturating_add(count);
        self.lost = self.lost.max(Some(self.base - 1));
    }

    /// Whether `frame` was delivered and can be predicted from.
    fn has(&self, frame: u32) -> bool {
        self.delivered.binary_search(&frame).is_ok()
    }

    /// Gives up on frames that are missing for too long and on those that
    /// depend on them.
    fn settle(&mut self, now: Duration) {
        let give_up = self.give_up_after();
        // References are older than the frame, so one pass is enough.
        for i in 0..self.slots.len() {
            let slot = &self.slots[i];
            let late = matches!(slot.state, State::Missing | State::Partial(_))
                && slot.missing_since.is_some_and(|t| now >= t + give_up);
            let orphan = slot
                .reference()
                .is_some_and(|r| match r.checked_sub(self.base) {
                    Some(index) => matches!(self.slots[index as usize].state, State::Dead),
                    None => !self.has(r),
                });
            if late || orphan {
                self.slots[i].state = State::Dead;
                self.lost = self.lost.max(Some(self.base + i as u32));
            }
        }
        while let Some(State::Dead) = self.slots.front().map(|s| &s.state) {
            self.drop_oldest(1);
        }
    }

    /// Long enough for a resend and its repetition.
    fn give_up_after(&self) -> Duration {
        (self.rtt * 3 + Duration::from_millis(5))
            .max(self.frame_interval * 2)
            .max(Duration::from_millis(50))
    }

    /// The next frame for the decoder, in order. A frame that can be decoded
    /// overtakes older ones that cannot.
    pub fn poll(&mut self, now: Duration) -> Option<ReadyFrame> {
        self.settle(now);
        let index = self.slots.iter().position(|slot| {
            matches!(slot.state, State::Complete(_)) && slot.reference().is_none_or(|r| self.has(r))
        })?;
        if index > 0 {
            self.drop_oldest(index as u32);
        }
        let State::Complete(complete) = self.slots.pop_front()?.state else {
            return None;
        };
        let header = complete.header;
        self.base += 1;
        self.lost = self.lost.filter(|lost| *lost > header.frame);
        if header.reference.is_none() {
            self.last_keyframe = Some(header.frame);
        }
        if self.delivered.len() == REFERENCES {
            self.delivered.pop_front();
        }
        self.delivered.push_back(header.frame);

        self.stats.delivered += 1;
        match complete.recovered {
            Recovery::None => {}
            Recovery::Resend => self.stats.recovered_by_resend += 1,
            Recovery::Parity => self.stats.recovered_by_parity += 1,
        }
        self.transfer
            .push(complete.completed.saturating_sub(complete.first_packet));
        let capture = Duration::from_micros(header.capture_us);
        Some(ReadyFrame {
            present_at: self.playout.present_at(now, capture, complete.completed),
            first_packet: complete.first_packet,
            completed: complete.completed,
            recovered: complete.recovered,
            frame: EncodedFrame {
                frame: header.frame,
                capture,
                reference: header.reference,
                data: complete.data,
            },
        })
    }

    /// The decoder failed on `frame`: only a keyframe helps. Ignored if one
    /// was delivered since.
    pub fn decode_failed(&mut self, frame: u32) {
        if self.last_keyframe.is_none_or(|k| k <= frame) {
            self.lost = self.lost.max(self.delivered.back().copied());
            self.delivered.clear();
        }
    }

    /// The report to send now, if one is due: every 20 ms, and at once when
    /// something new is missing. `rtt` is the connection's estimate.
    pub fn feedback(&mut self, now: Duration, rtt: Duration) -> Option<Feedback> {
        self.rtt = rtt;
        // The give-up time follows the round trip.
        self.settle(now);
        if self.reported.is_some_and(|at| now < at + REPORT_MIN_GAP) {
            return None;
        }
        let nacks = self.nacks(now);
        if nacks.is_empty() && self.reported.is_some_and(|at| now < at + REPORT_INTERVAL) {
            return None;
        }
        self.reported = Some(now);
        let report = self.report;
        self.report = report.wrapping_add(1);
        Some(Feedback {
            report,
            highest_seq: self.highest_seq,
            received: self.received,
            bytes: self.bytes,
            delay_us: self.queue_us.take().unwrap_or(0).clamp(0, u32::MAX.into()) as u32,
            newest: self.delivered.back().copied(),
            refresh: self.lost,
            nacks,
        })
    }

    /// When a resend that did not arrive is asked for again. A request can be
    /// lost as well, so every regular report repeats it; the source ignores
    /// what it sent again less than a round trip ago.
    fn repeat_after(&self) -> Duration {
        (self.rtt * 5 / 4 + Duration::from_millis(1)).min(REPORT_INTERVAL)
    }

    fn nacks(&mut self, now: Duration) -> Vec<Nack> {
        let repeat = self.repeat_after();
        let mut nacks = Vec::new();
        let mut ranges = 0;
        for (slot, frame) in self.slots.iter_mut().zip(self.base..) {
            let shards = match &mut slot.state {
                State::Missing if slot.asked.is_none_or(|at| now >= at + repeat) => {
                    slot.asked = Some(now);
                    Vec::new()
                }
                State::Partial(partial) => {
                    let shards = partial.ask(now, frame < self.sent_end, repeat);
                    if shards.is_empty() {
                        continue;
                    }
                    shards
                }
                _ => continue,
            };
            slot.missing_since.get_or_insert(now);
            ranges += shards.len();
            nacks.push(Nack { frame, shards });
            if ranges >= MAX_NACK_RANGES {
                break;
            }
        }
        nacks
    }

    /// When to call [`poll`](Receiver::poll) and
    /// [`feedback`](Receiver::feedback) again if nothing arrives before.
    pub fn deadline(&self, now: Duration) -> Duration {
        let Some(reported) = self.reported else {
            return now;
        };
        let repeat = self.repeat_after();
        let give_up = self.give_up_after();
        let mut next = reported + REPORT_INTERVAL;
        for (slot, frame) in self.slots.iter().zip(self.base..) {
            let ask = match &slot.state {
                State::Missing => slot.asked.map_or(now, |at| at + repeat),
                State::Partial(p) => p.next_ask(now, frame < self.sent_end, repeat),
                State::Complete(_) | State::Dead => continue,
            };
            next = next.min(ask.max(reported + REPORT_MIN_GAP));
            if let Some(since) = slot.missing_since {
                next = next.min(since + give_up);
            }
        }
        next
    }

    pub fn stats(&self) -> ReceiveStats {
        ReceiveStats {
            transfer: self.transfer.summary(),
            ..self.stats
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::packet::{encode, parity_shards, split};

    const MODE: DisplayMode = DisplayMode {
        width: 1920,
        height: 1080,
        refresh_mhz: 60_000,
        scale_milli: 1000,
    };
    const RTT: Duration = Duration::from_millis(4);

    const fn us(n: u64) -> Duration {
        Duration::from_micros(n)
    }

    /// The datagrams of a frame with 10 data shards and that much parity.
    fn frame(number: u32, reference: Option<u32>, parity: f64) -> Vec<Vec<u8>> {
        let frame = EncodedFrame {
            frame: number,
            capture: Duration::ZERO,
            reference,
            data: (0..11_000).map(|i| (i % 253) as u8).collect(),
        };
        let header = split(&frame, 1200, parity).unwrap();
        assert_eq!(header.data(), 10);
        let len = usize::from(header.shard_len);
        let parity = match header.parity {
            0 => Vec::new(),
            _ => parity_shards(&header, &frame.data).unwrap(),
        };
        let shards = frame.data.chunks(len).chain(parity.chunks(len));
        let datagrams = shards.enumerate().map(|(shard, payload)| {
            let header = VideoHeader {
                shard: shard as u16,
                ..header
            };
            encode(&MediaHeader::Video(header), payload)
        });
        datagrams.collect()
    }

    /// A receiver that sent its first report at time 0.
    fn receiver() -> Receiver {
        let mut receiver = Receiver::new(&MODE);
        assert!(receiver.feedback(us(0), RTT).is_some());
        receiver
    }

    /// Delivers packets 1 us apart from `at`; returns what is asked for.
    fn feed<'a>(
        receiver: &mut Receiver,
        at: Duration,
        packets: impl IntoIterator<Item = &'a Vec<u8>>,
    ) -> Vec<Nack> {
        let mut nacks = Vec::new();
        for (packet, n) in packets.into_iter().zip(0..) {
            receiver.datagram(at + us(n), packet).unwrap();
            let feedback = receiver.feedback(at + us(n), RTT);
            nacks.extend(feedback.into_iter().flat_map(|f| f.nacks));
        }
        nacks
    }

    fn missing(frame: u32, shards: &[(u16, u16)]) -> Nack {
        Nack {
            frame,
            shards: shards.to_vec(),
        }
    }

    #[test]
    fn a_gap_is_asked_for_after_three_later_packets() {
        let packets = frame(0, None, 0.0);
        let mut r = receiver();
        // 2 is missing; 3 and 4 may have overtaken it.
        assert_eq!(
            feed(&mut r, us(2_000), [0, 1, 3, 4].map(|i| &packets[i])),
            []
        );
        assert_eq!(
            feed(&mut r, us(2_010), [&packets[5]]),
            [missing(0, &[(2, 1)])]
        );
        // Asked again after a round trip and a quarter, plus 1 ms. By then
        // the frame has been silent, so its tail is missing too.
        assert_eq!(r.feedback(us(5_000), RTT), None);
        let tail = r.feedback(us(5_010), RTT).unwrap();
        assert_eq!(tail.nacks, [missing(0, &[(6, 4)])]);
        assert_eq!(r.deadline(us(5_010)), us(8_010));
        let again = r.feedback(us(8_010), RTT).unwrap();
        assert_eq!(again.nacks, [missing(0, &[(2, 1)])]);
    }

    #[test]
    fn parity_still_to_come_is_waited_for() {
        let packets = frame(0, None, 0.2);
        assert_eq!(packets.len(), 12);
        let mut r = receiver();
        let rest = packets.iter().skip(2);
        assert_eq!(feed(&mut r, us(2_000), rest), []);
        assert_eq!(r.poll(us(2_020)).unwrap().recovered, Recovery::Parity);
        // Three lost packets are more than two parity packets replace.
        let mut r = receiver();
        let asked = feed(&mut r, us(2_000), packets.iter().skip(3));
        assert_eq!(asked[0], missing(0, &[(0, 3)]));
    }

    #[test]
    fn a_frame_of_which_nothing_arrived_is_asked_for_as_a_whole() {
        let mut r = receiver();
        let asked = feed(&mut r, us(2_000), &frame(1, Some(0), 0.0)[..1]);
        assert_eq!(asked, [missing(0, &[])]);
        let idle = MediaHeader::Idle {
            seq: 9,
            sent_us: 0,
            frame: Some(2),
        };
        let asked = feed(&mut r, us(4_000), [&encode(&idle, &[])]);
        assert_eq!(asked, [missing(1, &[(1, 9)]), missing(2, &[])]);
    }

    #[test]
    fn a_decodable_frame_overtakes_and_the_rest_is_dropped() {
        let mut r = receiver();
        feed(&mut r, us(2_000), &frame(0, None, 0.0));
        assert_eq!(r.poll(us(2_020)).unwrap().frame.frame, 0);
        feed(&mut r, us(3_000), &frame(1, Some(0), 0.0)[1..]);
        feed(&mut r, us(4_000), &frame(2, Some(1), 0.0));
        assert_eq!(r.poll(us(4_020)), None);
        feed(&mut r, us(5_000), &frame(3, Some(0), 0.0));
        assert_eq!(r.poll(us(5_020)).unwrap().frame.frame, 3);
        // Too late now.
        feed(&mut r, us(6_000), &frame(1, Some(0), 0.0)[..1]);
        assert_eq!(r.poll(us(6_020)), None);
        assert_eq!(r.held_bytes(), 0);
        assert_eq!((r.stats().delivered, r.stats().dropped), (2, 2));
    }

    #[test]
    fn after_a_decode_error_only_a_keyframe_is_delivered() {
        let mut r = receiver();
        for n in 0..3_u32 {
            let at = us(2_000 + 100 * u64::from(n));
            feed(&mut r, at, &frame(n, n.checked_sub(1), 0.0));
            assert!(r.poll(at).is_some());
        }
        r.decode_failed(1);
        let report = r.feedback(us(22_000), RTT).unwrap();
        assert_eq!((report.newest, report.refresh), (None, Some(2)));
        feed(&mut r, us(23_000), &frame(3, Some(2), 0.0));
        assert_eq!(r.poll(us(23_020)), None);
        feed(&mut r, us(24_000), &frame(4, None, 0.0));
        assert_eq!(r.poll(us(24_020)).unwrap().frame.frame, 4);
        // The error was about frames before the keyframe.
        r.decode_failed(2);
        let report = r.feedback(us(50_000), RTT).unwrap();
        assert_eq!((report.newest, report.refresh), (Some(4), None));
    }

    #[test]
    fn packets_that_contradict_their_frame_are_refused() {
        let mut r = receiver();
        feed(&mut r, us(2_000), &frame(1, Some(0), 0.0)[..2]);
        let other = &frame(1, None, 0.0)[2];
        assert!(r.datagram(us(2_010), other).is_err());
    }

    #[test]
    fn the_queueing_delay_survives_the_wrap_of_the_send_time() {
        let mut r = receiver();
        // The source's clock is about to wrap; ours starts.
        let mut arrive = |n: u32, queued: u64| {
            let idle = MediaHeader::Idle {
                seq: n,
                sent_us: (u32::MAX - 150_000).wrapping_add(n * 100_000),
                frame: None,
            };
            let now = us(1_000_000 + u64::from(n) * 100_000 + queued);
            r.datagram(now, &encode(&idle, &[])).unwrap();
            r.feedback(now, RTT).unwrap().delay_us
        };
        assert_eq!(arrive(0, 0), 0);
        assert_eq!(arrive(1, 7_000), 7_000);
        assert_eq!(arrive(2, 12_000), 12_000);
        assert_eq!(arrive(3, 0), 0);
    }
}
