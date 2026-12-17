//! The source's side of a stream: splitting, pacing, resends, heartbeats,
//! stall detection and refresh requests.

use std::collections::VecDeque;
use std::time::Duration;

use super::packet::{self, Feedback, MediaHeader, VideoHeader};
use super::rate::{RateController, Sample};
use super::receive::REFERENCES;
use super::stats::{SourceStats, Window};
use super::{EncodedFrame, StreamConfig};
use crate::Result;
use crate::protocol::seq_newer;

/// Frames kept for resends: far more than a give-up time's worth.
const HISTORY_FRAMES: usize = 64;
const HISTORY_BYTES: usize = 32 * 1024 * 1024;
/// Pacing: an average frame leaves in a quarter of its interval. The minimum
/// keeps small frames from being stretched on a LAN.
const PACE_FACTOR: f64 = 4.0;
const MIN_PACE_KBPS: f64 = 200_000.0;
/// What may leave at once: a sleeping thread wakes up about this late.
const BURST: Duration = Duration::from_millis(1);
const IDLE_FIRST: Duration = Duration::from_millis(5);
const IDLE_MAX: Duration = Duration::from_millis(100);
/// Feedback silence that stops the video.
const STALL: Duration = Duration::from_millis(500);
/// Silence allowed before the first report: the viewer opens its window.
const STALL_FIRST: Duration = Duration::from_secs(2);

/// What to do next. Times are on the stream clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Send this datagram, then poll again.
    Send(Vec<u8>),
    /// Nothing to send before this time.
    Wait(Duration),
    /// Nothing to send until the first frame.
    Idle,
}

/// How the next frame must be decodable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// Predict from the previous frame as usual.
    None,
    /// Predict from this frame or an older one that the viewer has, or send a
    /// keyframe.
    From(u32),
    Keyframe,
}

/// Parameters of the next encode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodeRequest {
    /// Number the encoded frame will get.
    pub frame: u32,
    pub bitrate_kbps: u32,
    pub refresh: Refresh,
    /// Newest frame the viewer has, to keep as a reference.
    pub acked: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shard {
    Queued,
    Sent,
    Resent(Duration),
}

#[derive(Debug)]
struct Stored {
    header: VideoHeader,
    data: Vec<u8>,
    parity: Vec<u8>,
    shards: Vec<Shard>,
    pushed: Duration,
}

impl Stored {
    fn payload(&self, shard: usize) -> &[u8] {
        let len = usize::from(self.header.shard_len);
        let data = self.header.data();
        let (bytes, start) = match shard.checked_sub(data) {
            None => (&self.data, shard * len),
            Some(parity) => (&self.parity, parity * len),
        };
        &bytes[start..bytes.len().min(start + len)]
    }

    fn bytes(&self) -> usize {
        self.data.len() + self.parity.len()
    }
}

/// A frame that later ones may predict from.
#[derive(Debug)]
struct Reference {
    frame: u32,
    reference: Option<u32>,
    /// The viewer has it.
    delivered: bool,
}

/// Turns encoded frames into paced datagrams and answers the viewer's
/// feedback. The caller pushes frames, sends what [`poll`](Sender::poll)
/// returns and hands over every feedback datagram.
#[derive(Debug)]
pub struct Sender {
    /// Recent frames, oldest first.
    history: VecDeque<Stored>,
    /// Frames with packets not sent yet: frame and next shard.
    queue: VecDeque<(u32, u16)>,
    resends: VecDeque<(u32, u16)>,
    /// When the pacer lets the next packet go.
    next_at: Duration,
    seq: u32,
    sent: u64,
    last_packet: Duration,
    /// Frame of the video packet sent last.
    last_frame: Option<u32>,
    idle_gap: Duration,
    pushed: Option<u32>,
    /// Newest frame sent completely.
    complete: Option<u32>,
    /// When feedback silence becomes a stall; `None` before the first frame.
    silent_at: Option<Duration>,
    stalled: bool,
    last_report: Option<u32>,
    highest_seq: Option<u32>,
    received: u32,
    /// Newest frame the viewer delivered.
    newest: Option<u32>,
    /// The frames pushed last, ascending.
    references: VecDeque<Reference>,
    refresh: bool,
    /// Only a keyframe answers the refresh: predicting from a frame that the
    /// viewer should have did not help.
    keyframe: bool,
    /// The frame that answered the last refresh, and whether it was a
    /// keyframe.
    answer: Option<(u32, bool)>,
    rate: RateController,
    encode: Window,
    waiting: Window,
    frames: u32,
    resent: u32,
}

impl Sender {
    pub fn new(config: &StreamConfig) -> Sender {
        Sender {
            history: VecDeque::new(),
            queue: VecDeque::new(),
            resends: VecDeque::new(),
            next_at: Duration::ZERO,
            seq: 0,
            sent: 0,
            last_packet: Duration::ZERO,
            last_frame: None,
            idle_gap: IDLE_FIRST,
            pushed: None,
            complete: None,
            silent_at: None,
            stalled: false,
            last_report: None,
            highest_seq: None,
            received: 0,
            newest: None,
            references: VecDeque::new(),
            refresh: true,
            keyframe: false,
            answer: None,
            rate: RateController::new(config),
            encode: Window::default(),
            waiting: Window::default(),
            frames: 0,
            resent: 0,
        }
    }

    /// Whether to capture another frame now. Frames are skipped before
    /// capture, so nothing stale is ever queued.
    pub fn ready_for_frame(&self) -> bool {
        let whole = self.queue.iter().filter(|(_, next)| *next == 0).count();
        !self.stalled && whole <= 1
    }

    /// Parameters for encoding frame `frame`.
    pub fn request(&self, frame: u32) -> EncodeRequest {
        let share = 1.0 + self.rate.parity();
        EncodeRequest {
            frame,
            bitrate_kbps: (self.rate.target_kbps() / share) as u32,
            refresh: match self.newest {
                _ if !self.refresh => Refresh::None,
                Some(newest) if !self.keyframe => Refresh::From(newest),
                _ => Refresh::Keyframe,
            },
            acked: self.newest,
        }
    }

    /// Queues a frame just encoded. Frames are numbered consecutively from 0.
    /// `max_datagram` is what the connection takes now. Fails if the frame
    /// cannot be sent at all (empty, over 16 MiB, or a tiny `max_datagram`).
    pub fn push(&mut self, now: Duration, frame: EncodedFrame, max_datagram: usize) -> Result<()> {
        let header = packet::split(&frame, max_datagram, self.rate.parity())?;
        if self.stalled {
            return Ok(());
        }
        let parity = match header.parity {
            0 => Vec::new(),
            _ => packet::parity_shards(&header, &frame.data)?,
        };
        if self.refresh {
            let usable = |frame| !self.keyframe && self.delivered(frame);
            if frame.reference.is_none_or(usable) {
                // The viewer drops everything older once it has this frame.
                self.forget_frames();
                self.refresh = false;
                self.keyframe = false;
                self.answer = Some((frame.frame, frame.reference.is_none()));
            } else if frame.reference != frame.frame.checked_sub(1) {
                // The encoder has no reference that the viewer has. (One that
                // started before the refresh predicts from the last frame.)
                self.keyframe = true;
            }
        }
        if self.references.len() == REFERENCES {
            self.references.pop_front();
        }
        self.references.push_back(Reference {
            frame: frame.frame,
            reference: frame.reference,
            delivered: false,
        });
        self.silent_at.get_or_insert(now + STALL_FIRST);
        self.frames += 1;
        self.pushed = Some(frame.frame);
        self.encode.push(now.saturating_sub(frame.capture));
        self.queue.push_back((frame.frame, 0));
        self.history.push_back(Stored {
            shards: vec![Shard::Queued; header.total()],
            header,
            data: frame.data,
            parity,
            pushed: now,
        });
        while self.history.len() > HISTORY_FRAMES
            || (self.history.len() > 1
                && self.history.iter().map(Stored::bytes).sum::<usize>() > HISTORY_BYTES)
        {
            self.history.pop_front();
        }
        Ok(())
    }

    pub fn poll(&mut self, now: Duration) -> Next {
        let Some(silent_at) = self.silent_at else {
            return Next::Idle;
        };
        if !self.stalled && now >= silent_at {
            self.stalled = true;
            self.idle_gap = IDLE_MAX;
            self.forget_frames();
        }
        let stall = if self.stalled {
            Duration::MAX
        } else {
            silent_at
        };
        if let Some((index, shard, resend)) = self.next_packet() {
            if now < self.next_at {
                return Next::Wait(self.next_at.min(stall));
            }
            return Next::Send(self.video(now, index, shard, resend));
        }
        let due = self.last_packet + self.idle_gap;
        if now < due {
            return Next::Wait(due.min(stall));
        }
        self.idle_gap = (self.idle_gap * 2).min(IDLE_MAX);
        let header = MediaHeader::Idle {
            seq: self.seq,
            sent_us: wrapping_us(now),
            frame: self.complete,
        };
        let datagram = packet::encode(&header, &[]);
        self.count(now, &datagram);
        Next::Send(datagram)
    }

    /// The next packet to send, resends first, and whether it is one. Skips
    /// frames that were forgotten.
    fn next_packet(&mut self) -> Option<(usize, u16, bool)> {
        for resend in [true, false] {
            let queue = if resend {
                &mut self.resends
            } else {
                &mut self.queue
            };
            while let Some(&(frame, shard)) = queue.front() {
                if let Ok(index) = find(&self.history, frame) {
                    return Some((index, shard, resend));
                }
                queue.pop_front();
            }
        }
        None
    }

    /// Takes a packet off its queue and encodes it.
    fn video(&mut self, now: Duration, index: usize, shard: u16, resend: bool) -> Vec<u8> {
        let stored = &mut self.history[index];
        let frame = stored.header.frame;
        if resend {
            self.resends.pop_front();
            self.resent += 1;
            stored.shards[usize::from(shard)] = Shard::Resent(now);
        } else {
            stored.shards[usize::from(shard)] = Shard::Sent;
            if shard == 0 {
                self.waiting.push(now.saturating_sub(stored.pushed));
            }
            if usize::from(shard) + 1 == stored.shards.len() {
                self.queue.pop_front();
                self.complete = Some(frame);
            } else {
                self.queue[0].1 += 1;
            }
        }
        self.last_frame = Some(frame);
        self.idle_gap = IDLE_FIRST;
        let header = MediaHeader::Video(VideoHeader {
            seq: self.seq,
            sent_us: wrapping_us(now),
            shard,
            ..stored.header
        });
        let datagram = packet::encode(&header, stored.payload(shard.into()));
        self.count(now, &datagram);
        let pace = MIN_PACE_KBPS.max(self.rate.target_kbps() * PACE_FACTOR) * 1000.0;
        self.next_at = self.next_at.max(now.saturating_sub(BURST))
            + Duration::from_secs_f64(datagram.len() as f64 * 8.0 / pace);
        datagram
    }

    fn count(&mut self, now: Duration, datagram: &[u8]) {
        self.seq = self.seq.wrapping_add(1);
        self.sent += datagram.len() as u64;
        self.last_packet = now;
    }

    /// Nothing of the frames so far is sent or resent any more.
    fn forget_frames(&mut self) {
        self.history.clear();
        self.queue.clear();
        self.resends.clear();
    }

    /// The video datagram that [`poll`](Sender::poll) returned last no longer
    /// fits the path MTU. Its frame cannot be cut again, so it is forgotten
    /// and the next one must do without it.
    pub fn too_large(&mut self) {
        if let Some(frame) = self.last_frame
            && let Ok(index) = find(&self.history, frame)
        {
            self.history.remove(index);
            self.refresh = true;
        }
    }

    /// Takes a report of the viewer. `rtt` is the connection's estimate.
    pub fn feedback(&mut self, now: Duration, feedback: &Feedback, rtt: Duration) {
        if !seq_newer(feedback.report, self.last_report) {
            return;
        }
        self.last_report = Some(feedback.report);
        if let Some(silent_at) = &mut self.silent_at {
            *silent_at = now + STALL;
        }
        if self.stalled {
            self.stalled = false;
            self.refresh = true;
        }
        // A frame that was never sent cannot be predicted from.
        self.newest = feedback.newest.filter(|f| Some(*f) <= self.pushed);
        self.mark_delivered();
        // A refresh on its way answers the loss of older frames, not its own.
        let answer = self.answer.map(|(frame, _)| frame);
        if feedback.refresh.is_some_and(|lost| Some(lost) >= answer) {
            self.refresh = true;
            let predicted = matches!(self.answer, Some((_, false)));
            self.keyframe |= predicted && self.newest < answer;
        }
        for nack in &feedback.nacks {
            self.resend(now, nack.frame, &nack.shards, rtt);
        }

        let received = feedback.received.wrapping_sub(self.received);
        self.received = feedback.received;
        let expected = match feedback.highest_seq {
            // Sequence numbers start at 0.
            Some(seq) => seq.wrapping_sub(self.highest_seq.unwrap_or(u32::MAX)),
            None => 0,
        };
        self.highest_seq = feedback.highest_seq.or(self.highest_seq);
        self.rate.report(&Sample {
            now,
            rtt,
            queue: (received > 0).then(|| Duration::from_micros(feedback.delay_us.into())),
            expected,
            received,
            sent: self.sent,
            delivered: feedback.bytes,
        });
    }

    /// The viewer delivers a frame only after its reference, so it has
    /// `newest` and everything that predicts from. Without a `newest` it has
    /// nothing.
    fn mark_delivered(&mut self) {
        if self.newest.is_none() {
            self.references.iter_mut().for_each(|r| r.delivered = false);
        }
        let mut next = self.newest;
        while let Some(index) = next.and_then(|frame| self.reference(frame)) {
            let reference = &mut self.references[index];
            if reference.delivered {
                break;
            }
            reference.delivered = true;
            next = reference.reference;
        }
    }

    fn delivered(&self, frame: u32) -> bool {
        self.reference(frame)
            .is_some_and(|index| self.references[index].delivered)
    }

    fn reference(&self, frame: u32) -> Option<usize> {
        self.references
            .binary_search_by_key(&frame, |r| r.frame)
            .ok()
    }

    fn resend(&mut self, now: Duration, frame: u32, ranges: &[(u16, u16)], rtt: Duration) {
        let Ok(index) = find(&self.history, frame) else {
            return;
        };
        let shards = &mut self.history[index].shards;
        let all = [(0, u16::MAX)];
        for &(start, count) in if ranges.is_empty() { &all } else { ranges } {
            let (start, count) = (usize::from(start), usize::from(count));
            for (shard, state) in shards.iter_mut().enumerate().skip(start).take(count) {
                let due = match *state {
                    Shard::Queued => false,
                    Shard::Sent => true,
                    // The last resend may still be on its way.
                    Shard::Resent(at) => now >= at + rtt,
                };
                if due {
                    *state = Shard::Queued;
                    self.resends.push_back((frame, shard as u16));
                }
            }
        }
    }

    pub fn stats(&self) -> SourceStats {
        let permille = |ratio: f64| (ratio * 1000.0).round() as u16;
        SourceStats {
            encode: self.encode.summary(),
            queue: self.waiting.summary(),
            frames: self.frames,
            resent: self.resent,
            sent_kbps: self.rate.sent_kbps() as u32,
            target_kbps: self.rate.target_kbps() as u32,
            loss_permille: permille(self.rate.smoothed_loss()),
            parity_permille: permille(self.rate.parity()),
        }
    }
}

fn find(history: &VecDeque<Stored>, frame: u32) -> Result<usize, usize> {
    history.binary_search_by_key(&frame, |s| s.header.frame)
}

fn wrapping_us(now: Duration) -> u32 {
    now.as_micros() as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::{Chroma, Codec, DisplayMode, Nack};

    const RTT: Duration = Duration::from_millis(10);

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn sender() -> Sender {
        Sender::new(&StreamConfig {
            codec: Codec::Synthetic,
            chroma: Chroma::Yuv420,
            mode: DisplayMode {
                width: 1920,
                height: 1080,
                refresh_mhz: 60_000,
                scale_milli: 1000,
            },
            max_bitrate_kbps: 100_000,
        })
    }

    /// Pushes frame `n` of `len` bytes that predicts from the one before.
    fn push(sender: &mut Sender, now: Duration, n: u32, len: usize) {
        let frame = EncodedFrame {
            frame: n,
            capture: now,
            reference: n.checked_sub(1),
            data: vec![n as u8; len],
        };
        sender.push(now, frame, 1200).unwrap();
    }

    /// Pushes frame `n` with that reference.
    fn push_predicted(sender: &mut Sender, n: u32, reference: Option<u32>) {
        let frame = EncodedFrame {
            frame: n,
            capture: ms(50),
            reference,
            data: vec![0; 100],
        };
        sender.push(ms(50), frame, 1200).unwrap();
    }

    /// Everything sent up to `until`: time, frame and shard; `None` for a
    /// heartbeat.
    fn drain(
        sender: &mut Sender,
        from: Duration,
        until: Duration,
    ) -> Vec<(Duration, Option<(u32, u16)>)> {
        let mut now = from;
        let mut sent = Vec::new();
        while now <= until {
            match sender.poll(now) {
                Next::Send(datagram) => sent.push((
                    now,
                    match packet::decode(&datagram).unwrap().0 {
                        MediaHeader::Video(h) => Some((h.frame, h.shard)),
                        MediaHeader::Idle { .. } => None,
                    },
                )),
                Next::Wait(at) => now = at,
                Next::Idle => break,
            }
        }
        sent
    }

    fn report(report: u32) -> Feedback {
        Feedback {
            report,
            ..Feedback::default()
        }
    }

    #[test]
    fn heartbeats_back_off() {
        let mut s = sender();
        assert_eq!(s.poll(ms(0)), Next::Idle);
        push(&mut s, ms(0), 0, 100);
        let sent = drain(&mut s, ms(0), ms(400));
        let times: Vec<_> = sent.iter().map(|(at, _)| at.as_millis()).collect();
        assert_eq!(times, [0, 5, 15, 35, 75, 155, 255, 355]);
        push(&mut s, ms(400), 1, 100);
        assert_eq!(drain(&mut s, ms(400), ms(406)).len(), 2);
    }

    #[test]
    fn packets_are_paced() {
        let mut s = sender();
        push(&mut s, ms(10), 0, 100_000);
        let sent = drain(&mut s, ms(10), ms(100));
        let done = sent.iter().rfind(|(_, packet)| packet.is_some()).unwrap().0;
        // 100 kB at 200 Mbit/s take 4 ms; the first millisecond goes at once.
        assert!((ms(13)..ms(14)).contains(&done), "{done:?}");
    }

    #[test]
    fn silence_stops_the_video_until_the_next_report() {
        let mut s = sender();
        // Nothing is heard for 2 s while the viewer opens its window.
        for n in 0..119 {
            push(&mut s, ms(u64::from(n) * 1000 / 60), n, 100);
            drain(
                &mut s,
                ms(u64::from(n) * 1000 / 60),
                ms(u64::from(n + 1) * 1000 / 60),
            );
        }
        assert!(s.ready_for_frame());
        s.feedback(ms(1_990), &report(0), RTT);
        push(&mut s, ms(2_480), 119, 100_000);
        let sent = drain(&mut s, ms(2_489), ms(2_800));
        assert!(!s.ready_for_frame());
        let last_video = sent.iter().rfind(|(_, packet)| packet.is_some()).unwrap().0;
        assert!(last_video < ms(2_490));
        assert!(sent.iter().filter(|(at, _)| *at >= ms(2_490)).count() <= 4);
        // A frame that was being encoded is not sent into the dead link.
        push(&mut s, ms(2_800), 120, 100);
        assert!(
            drain(&mut s, ms(2_800), ms(3_000))
                .iter()
                .all(|(_, p)| p.is_none())
        );

        let again = Feedback {
            newest: Some(118),
            ..report(1)
        };
        s.feedback(ms(3_000), &again, RTT);
        assert!(s.ready_for_frame());
        assert_eq!(s.request(121).refresh, Refresh::From(118));
    }

    #[test]
    fn resends_go_first_and_once_per_round_trip() {
        let mut s = sender();
        push(&mut s, ms(0), 0, 5_000);
        drain(&mut s, ms(0), ms(1));
        push(&mut s, ms(2), 1, 2_000);
        let nack = |n| Feedback {
            nacks: vec![Nack {
                frame: 0,
                shards: vec![(1, 1), (3, 9)],
            }],
            ..report(n)
        };
        s.feedback(ms(2), &nack(0), RTT);
        let packets = |s: &mut Sender, from, until| -> Vec<(u32, u16)> {
            let sent = drain(s, from, until);
            sent.into_iter().filter_map(|(_, packet)| packet).collect()
        };
        assert_eq!(
            packets(&mut s, ms(2), ms(3)),
            [(0, 1), (0, 3), (0, 4), (1, 0), (1, 1)]
        );
        s.feedback(ms(11), &nack(1), RTT);
        assert_eq!(packets(&mut s, ms(11), ms(11)), []);
        // A report that was overtaken says nothing new.
        s.feedback(ms(13), &nack(1), RTT);
        assert_eq!(packets(&mut s, ms(13), ms(13)), []);
        s.feedback(ms(13), &nack(2), RTT);
        assert_eq!(packets(&mut s, ms(13), ms(14)), [(0, 1), (0, 3), (0, 4)]);
    }

    #[test]
    fn frames_are_skipped_while_two_wait() {
        let mut s = sender();
        for n in 0..3 {
            assert!(s.ready_for_frame(), "{n}");
            push(&mut s, ms(0), n, 50_000);
            if n == 0 {
                s.poll(ms(0));
            }
        }
        assert!(!s.ready_for_frame());
        drain(&mut s, ms(0), ms(3));
        assert!(s.ready_for_frame());
    }

    #[test]
    fn a_frame_too_large_for_the_path_is_forgotten() {
        let mut s = sender();
        push(&mut s, ms(0), 0, 5_000);
        assert_eq!(s.request(1).refresh, Refresh::None);
        assert!(matches!(s.poll(ms(0)), Next::Send(_)));
        s.too_large();
        assert!(
            drain(&mut s, ms(0), ms(20))
                .iter()
                .all(|(_, p)| p.is_none())
        );
        assert_eq!(s.request(1).refresh, Refresh::Keyframe);
    }

    #[test]
    fn a_refresh_follows_every_frame_given_up_once() {
        let mut s = sender();
        for n in 0..4 {
            push(&mut s, ms(0), n, 100);
        }
        let lost = |n, frame| Feedback {
            newest: Some(1),
            refresh: Some(frame),
            ..report(n)
        };
        s.feedback(ms(50), &lost(0, 2), RTT);
        assert_eq!(s.request(4).refresh, Refresh::From(1));
        push_predicted(&mut s, 4, Some(1));
        // Frame 3 needed frame 2. The answer is still on its way.
        s.feedback(ms(55), &lost(1, 3), RTT);
        assert_eq!(s.request(5).refresh, Refresh::None);
        // The answer did not help either: no more guessing.
        s.feedback(ms(60), &lost(2, 4), RTT);
        assert_eq!(s.request(5).refresh, Refresh::Keyframe);
        push_predicted(&mut s, 5, None);
        assert_eq!(s.request(6).refresh, Refresh::None);
        // A later loss starts over.
        let later = Feedback {
            newest: Some(5),
            refresh: Some(6),
            ..report(3)
        };
        push(&mut s, ms(60), 6, 100);
        s.feedback(ms(70), &later, RTT);
        assert_eq!(s.request(7).refresh, Refresh::From(5));
    }

    #[test]
    fn the_viewer_cannot_have_a_frame_that_was_never_sent() {
        let mut s = sender();
        push(&mut s, ms(0), 0, 100);
        let wrong = Feedback {
            newest: Some(1),
            refresh: Some(0),
            ..report(0)
        };
        s.feedback(ms(5), &wrong, RTT);
        assert_eq!(s.request(1).refresh, Refresh::Keyframe);
    }

    #[test]
    fn an_answer_may_predict_from_any_frame_the_viewer_has() {
        let mut s = sender();
        for n in 0..6 {
            push(&mut s, ms(0), n, 100);
        }
        let lost = Feedback {
            newest: Some(3),
            refresh: Some(5),
            ..report(0)
        };
        s.feedback(ms(50), &lost, RTT);
        // Its encoding began before the report.
        push_predicted(&mut s, 6, Some(5));
        assert_eq!(s.request(7).refresh, Refresh::From(3));
        // 1 was never reported itself, but 3 needed it.
        push_predicted(&mut s, 7, Some(1));
        assert_eq!(s.request(8).refresh, Refresh::None);

        // The viewer never got 5, so an encoder that predicts from it has
        // nothing better: only a keyframe ends this.
        let again = Feedback {
            newest: Some(7),
            refresh: Some(8),
            ..report(1)
        };
        push_predicted(&mut s, 8, Some(7));
        s.feedback(ms(70), &again, RTT);
        push_predicted(&mut s, 9, Some(5));
        assert_eq!(s.request(10).refresh, Refresh::Keyframe);
    }
}
