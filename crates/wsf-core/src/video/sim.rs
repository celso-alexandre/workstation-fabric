//! A `Sender` and a `Receiver` joined by a simulated link in virtual time:
//! seeded loss, delay, jitter (hence reordering), a bottleneck with a
//! drop-tail queue, and outages. The same seed gives the same run.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::time::Duration;

use super::packet::{self, MediaHeader};
use super::receive::MAX_BYTES;
use super::synthetic::mix;
use super::{
    Chroma, Codec, Decoder, DisplayMode, EncodedFrame, Encoder, Feedback, Next, Receiver, Recovery,
    Sender, StreamConfig, SyntheticDecoder, SyntheticEncoder,
};

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

const fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

const MODE: DisplayMode = DisplayMode {
    width: 1920,
    height: 1080,
    refresh_mhz: 60_000,
    scale_milli: 1000,
};

/// A typical QUIC datagram limit on Ethernet.
const MAX_DATAGRAM: usize = 1_400;

/// One direction.
struct Link {
    delay: Duration,
    /// Up to this much extra delay per datagram.
    jitter: Duration,
    loss: f64,
    kbps: f64,
    /// Bytes the bottleneck queues before it drops.
    buffer: f64,
    outage: Range<Duration>,
    /// Frame whose packets never arrive.
    blocked: Option<u32>,
    random: u64,
    /// When the bottleneck has sent everything queued.
    free_at: Duration,
    flying: BTreeMap<(Duration, u64), Vec<u8>>,
}

impl Link {
    fn new(delay: Duration, seed: u64) -> Link {
        Link {
            delay,
            jitter: Duration::ZERO,
            loss: 0.0,
            kbps: 1_000_000.0,
            buffer: 256_000.0,
            outage: Duration::ZERO..Duration::ZERO,
            blocked: None,
            random: mix(seed),
            free_at: Duration::ZERO,
            flying: BTreeMap::new(),
        }
    }

    /// From 0 to 1.
    fn random(&mut self) -> f64 {
        self.random = self.random.wrapping_add(1);
        (mix(self.random) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn queue(&self, now: Duration) -> Duration {
        self.free_at.saturating_sub(now)
    }

    fn send(&mut self, now: Duration, datagram: Vec<u8>) {
        let bits = datagram.len() as f64 * 8.0;
        let queued = self.queue(now).as_secs_f64() * self.kbps * 1000.0 / 8.0;
        if self.outage.contains(&now)
            || queued + datagram.len() as f64 > self.buffer
            || self.random() < self.loss
        {
            return;
        }
        self.free_at = self.free_at.max(now) + Duration::from_secs_f64(bits / self.kbps / 1000.0);
        let at = self.free_at + self.delay + self.jitter.mul_f64(self.random());
        self.flying.insert((at, self.random), datagram);
    }

    fn next(&self) -> Duration {
        self.flying
            .first_key_value()
            .map_or(Duration::MAX, |((at, _), _)| *at)
    }

    fn arrived(&mut self, now: Duration) -> Option<Vec<u8>> {
        let entry = self.flying.first_entry().filter(|e| e.key().0 <= now)?;
        Some(entry.remove())
    }
}

struct Delivered {
    at: Duration,
    capture: Duration,
    frame: u32,
    keyframe: bool,
    recovered: Recovery,
}

/// State of the source at one report of the viewer.
struct Report {
    at: Duration,
    target_kbps: u32,
    /// What the bottleneck holds.
    queue: Duration,
}

struct Sim {
    now: Duration,
    frame_interval: Duration,
    sender: Sender,
    receiver: Receiver,
    encoder: SyntheticEncoder,
    decoder: SyntheticDecoder,
    /// Source to viewer and back.
    down: Link,
    up: Link,
    /// Ticks of the display so far and after how many it stays still.
    ticks: u32,
    still_after: u32,
    sent: HashMap<u32, Vec<u8>>,
    /// Frames that do not predict from the one before.
    refreshed: Vec<u32>,
    sender_at: Duration,
    receiver_at: Duration,

    delivered: Vec<Delivered>,
    reports: Vec<Report>,
    last_video: Duration,
    nacks: usize,
    refreshes: usize,
    parity_packets: usize,
}

impl Sim {
    fn new(max_bitrate_kbps: u32, rtt: Duration, seed: u64) -> Sim {
        Sim {
            now: Duration::ZERO,
            frame_interval: MODE.frame_interval(),
            sender: Sender::new(&StreamConfig {
                codec: Codec::Synthetic,
                chroma: Chroma::Yuv420,
                mode: MODE,
                max_bitrate_kbps,
            }),
            receiver: Receiver::new(&MODE),
            encoder: SyntheticEncoder::new(&MODE, false),
            decoder: SyntheticDecoder::default(),
            down: Link::new(rtt / 2, seed),
            up: Link::new(rtt / 2, !seed),
            ticks: 0,
            still_after: u32::MAX,
            sent: HashMap::new(),
            refreshed: Vec::new(),
            sender_at: Duration::MAX,
            receiver_at: Duration::ZERO,
            delivered: Vec::new(),
            reports: Vec::new(),
            last_video: Duration::ZERO,
            nacks: 0,
            refreshes: 0,
            parity_packets: 0,
        }
    }

    /// What QUIC would measure.
    fn rtt(&self) -> Duration {
        self.down.delay + self.up.delay + self.down.queue(self.now)
    }

    fn run(&mut self, until: Duration) {
        loop {
            let tick = match self.ticks < self.still_after {
                true => self.frame_interval * self.ticks,
                false => Duration::MAX,
            };
            let next = [
                tick,
                self.sender_at,
                self.receiver_at,
                self.down.next(),
                self.up.next(),
            ];
            let next = next.into_iter().min().unwrap();
            if next > until {
                self.now = until;
                return;
            }
            self.now = next;
            self.source(tick == next);
            self.viewer();
        }
    }

    fn source(&mut self, tick: bool) {
        let now = self.now;
        while let Some(datagram) = self.up.arrived(now) {
            let feedback = Feedback::decode(&datagram).unwrap();
            self.sender.feedback(now, &feedback, self.rtt());
            self.reports.push(Report {
                at: now,
                target_kbps: self.sender.stats().target_kbps,
                queue: self.down.queue(now),
            });
        }
        if tick {
            self.ticks += 1;
            if self.sender.ready_for_frame() {
                self.capture();
            }
        }
        loop {
            match self.sender.poll(now) {
                Next::Send(datagram) => {
                    let (header, _) = packet::decode(&datagram).unwrap();
                    let mut blocked = false;
                    if let MediaHeader::Video(h) = header {
                        self.last_video = now;
                        self.parity_packets += usize::from(usize::from(h.shard) >= h.data());
                        blocked = self.down.blocked == Some(h.frame);
                    }
                    if !blocked {
                        self.down.send(now, datagram);
                    }
                }
                Next::Wait(at) => {
                    assert!(at > now);
                    self.sender_at = at;
                    return;
                }
                Next::Idle => {
                    self.sender_at = Duration::MAX;
                    return;
                }
            }
        }
    }

    fn capture(&mut self) {
        let frame = self.sent.len() as u32;
        let request = self.sender.request(frame);
        let encoded = self.encoder.encode(&self.ticks, &request).unwrap().unwrap();
        self.sent.insert(frame, encoded.data.clone());
        if encoded.reference.is_none() || encoded.reference != frame.checked_sub(1) {
            self.refreshed.push(frame);
        }
        let frame = EncodedFrame {
            frame,
            capture: self.now,
            reference: encoded.reference,
            data: encoded.data,
        };
        self.sender.push(self.now, frame, MAX_DATAGRAM).unwrap();
    }

    /// Follows the calling order that `Receiver` documents.
    fn viewer(&mut self) {
        let now = self.now;
        let mut datagram = self.down.arrived(now);
        if datagram.is_none() && now < self.receiver_at {
            return;
        }
        loop {
            if let Some(datagram) = &datagram {
                self.receiver.datagram(now, datagram).unwrap();
            }
            while let Some(ready) = self.receiver.poll(now) {
                let frame = ready.frame;
                assert_eq!(frame.data, self.sent[&frame.frame]);
                self.decoder.decode(&frame).unwrap();
                self.delivered.push(Delivered {
                    at: now,
                    capture: frame.capture,
                    frame: frame.frame,
                    keyframe: frame.reference.is_none(),
                    recovered: ready.recovered,
                });
            }
            if let Some(feedback) = self.receiver.feedback(now, self.rtt()) {
                self.nacks += feedback.nacks.len();
                self.refreshes += usize::from(feedback.refresh.is_some());
                self.up.send(now, feedback.encode(MAX_DATAGRAM));
            }
            datagram = self.down.arrived(now);
            if datagram.is_none() {
                break;
            }
        }
        self.receiver_at = self.receiver.deadline(now);
        assert!(self.receiver_at > now);
    }

    /// Longest time between two frames, counting from `from`.
    fn longest_freeze(&self, from: Duration) -> Duration {
        let times = self.delivered.iter().map(|d| d.at).filter(|at| *at >= from);
        let times: Vec<_> = [from].into_iter().chain(times).collect();
        times.windows(2).map(|w| w[1] - w[0]).max().unwrap()
    }

    /// Longest time from capture to delivery.
    fn worst_latency(&self) -> Duration {
        let latency = self.delivered.iter().map(|d| d.at - d.capture);
        latency.max().unwrap()
    }

    fn keyframes(&self) -> Vec<u32> {
        let keyframes = self.delivered.iter().filter(|d| d.keyframe);
        keyframes.map(|d| d.frame).collect()
    }

    /// Shown with `--nocapture`.
    fn print(&self, name: &str) {
        let recovered = |by| {
            let frames = self.delivered.iter().filter(|d| d.recovered == by);
            frames.count()
        };
        println!(
            "{name}: {} of {} frames delivered ({} by resend, {} by parity), longest freeze {:?}, \
             worst latency {:?}, {} nacks, {} reports asking for a refresh, {} parity packets, \
             keyframes {:?}, target {} kbit/s",
            self.delivered.len(),
            self.sent.len(),
            recovered(Recovery::Resend),
            recovered(Recovery::Parity),
            self.longest_freeze(Duration::ZERO),
            self.worst_latency(),
            self.nacks,
            self.refreshes,
            self.parity_packets,
            self.keyframes(),
            self.sender.stats().target_kbps,
        );
    }
}

/// All frames sent arrived, in order.
fn assert_all_delivered(sim: &Sim) {
    let frames = sim.delivered.iter().map(|d| d.frame);
    assert!(frames.eq(0..sim.sent.len() as u32));
}

#[test]
fn clean_link_delivers_everything_without_recovery() {
    // In the second run a packet can overtake the two before it: at 1 Gbit/s
    // they arrive 11 us apart.
    for jitter in [Duration::ZERO, Duration::from_micros(30)] {
        let mut sim = Sim::new(50_000, ms(1), 1);
        sim.down.jitter = jitter;
        sim.still_after = 600;
        sim.run(s(11));
        sim.print("clean");
        assert_eq!(sim.sent.len(), 600);
        assert_all_delivered(&sim);
        assert_eq!((sim.nacks, sim.refreshes, sim.parity_packets), (0, 0, 0));
        // The first frame is a keyframe, six times the average size.
        assert!(sim.delivered[0].at < ms(17));
        let later = sim.delivered[1..].iter().map(|d| d.at - d.capture).max();
        assert!(later.unwrap() < ms(8), "{later:?}");
    }
}

#[test]
fn heavy_jitter_loses_no_frames() {
    let mut sim = Sim::new(50_000, ms(4), 1);
    sim.down.jitter = ms(5);
    sim.up.jitter = ms(5);
    sim.still_after = 600;
    sim.run(s(11));
    sim.print("5 ms jitter");
    println!("  {} packets sent again", sim.sender.stats().resent);
    assert_all_delivered(&sim);
    assert_eq!(sim.refreshes, 0);
}

#[test]
fn random_loss_on_a_short_round_trip_is_repaired() {
    for seed in 0..2 {
        let mut sim = Sim::new(50_000, ms(1), seed);
        sim.down.loss = 0.02;
        sim.up.loss = 0.02;
        sim.still_after = 300;
        sim.run(s(6));
        sim.print("2 % loss, 1 ms");
        assert_all_delivered(&sim);
        assert_eq!(sim.refreshes, 0);
        assert!(sim.nacks > 0);
    }
}

#[test]
fn loss_on_a_long_round_trip_is_covered_by_parity() {
    for seed in 0..2 {
        let mut sim = Sim::new(20_000, ms(30), seed);
        sim.down.loss = 0.05;
        sim.up.loss = 0.05;
        sim.still_after = 400;
        sim.run(s(8));
        sim.print("5 % loss, 30 ms");
        let recovered = |by| sim.delivered.iter().filter(|d| d.recovered == by).count();
        assert!(recovered(Recovery::Parity) > recovered(Recovery::Resend));
        assert!(sim.delivered.len() * 100 >= sim.sent.len() * 97);
        assert!(sim.longest_freeze(Duration::ZERO) <= ms(250));
    }
}

#[test]
fn the_picture_returns_soon_after_an_outage() {
    for rtt in [ms(1), ms(30)] {
        // In the middle of a frame, and between two frames.
        for start in [s(2), ms(2_010)] {
            let mut sim = Sim::new(50_000, rtt, 1);
            let back = start + ms(300);
            sim.down.outage = start..back;
            sim.up.outage = start..back;
            sim.run(s(4));
            sim.print("300 ms outage");
            let fresh = sim.delivered.iter().find(|d| d.capture >= back).unwrap();
            let after = fresh.at - back;
            println!("  frame captured after the outage at +{after:?}");
            assert!(after <= ms(200));
            assert!(sim.longest_freeze(back + ms(200)) < ms(100));
        }
    }
}

#[test]
fn the_rate_follows_the_capacity_of_the_link() {
    let mut sim = Sim::new(150_000, ms(4), 1);
    sim.down.kbps = 200_000.0;
    sim.run(s(3));
    sim.down.kbps = 20_000.0;
    sim.run(s(15));
    sim.print("200 to 20 Mbit/s");
    let settled: Vec<&Report> = sim.reports.iter().filter(|r| r.at > s(6)).collect();
    let targets: Vec<u32> = settled.iter().map(|r| r.target_kbps).collect();
    let average = targets.iter().sum::<u32>() / targets.len() as u32;
    // Reports come every 20 ms: the smallest queue of five is the standing
    // one. It may grow for a moment when the rate probes for more.
    let standing = settled.chunks(5).map(|c| c.iter().map(|r| r.queue).min());
    let standing: Vec<Duration> = standing.flatten().collect();
    let high = standing.iter().filter(|q| **q >= ms(20)).count();
    println!(
        "  after 3 s: target {:?} to {:?} kbit/s, average {average}; standing queue at most {:?}, \
         from 20 ms in {high} of {} windows; longest freeze of the drop {:?}",
        targets.iter().min().unwrap(),
        targets.iter().max().unwrap(),
        standing.iter().max().unwrap(),
        standing.len(),
        sim.longest_freeze(s(3)),
    );
    assert!(average < 20_000);
    assert!(high * 20 <= standing.len());

    let before = sim.sender.stats().target_kbps;
    sim.down.kbps = 200_000.0;
    sim.run(s(25));
    let after = sim.sender.stats().target_kbps;
    println!("  10 s after the capacity returned: {before} to {after} kbit/s");
    assert!(after > before * 3 / 2);
}

#[test]
fn a_dead_link_stops_the_video() {
    let mut sim = Sim::new(50_000, ms(1), 1);
    sim.run(s(2));
    sim.down.outage = s(2)..s(5);
    sim.up.outage = s(2)..s(5);
    sim.run(s(5));
    println!("dead link: last video at +{:?}", sim.last_video - s(2));
    assert!(sim.last_video <= ms(2_600));
    sim.run(s(6));
    let back = sim.delivered.iter().find(|d| d.at > s(5)).unwrap();
    println!("  video again at +{:?}", back.at - s(5));
    assert!(back.at < ms(5_200));
}

#[test]
fn a_lost_tail_on_a_still_screen_is_recovered() {
    // The last frame is sent at 150 ms. Its first packets get through, then
    // none of them.
    for start in [Duration::from_micros(150_300), ms(149)] {
        let mut sim = Sim::new(50_000, ms(1), 1);
        sim.still_after = 10;
        sim.down.outage = start..ms(153);
        sim.run(s(1));
        sim.print("lost tail");
        assert_all_delivered(&sim);
        let last = sim.delivered.last().unwrap();
        println!("  last frame after {:?}", last.at - last.capture);
        assert_eq!((last.frame, last.recovered), (9, Recovery::Resend));
        assert_eq!(sim.refreshes, 0);
    }
}

/// One that predicts a refresh from any frame, one that only sends
/// keyframes, and one with a long-term reference in every `interval` frames.
fn encoder(kind: u64, interval: u32) -> SyntheticEncoder {
    match kind {
        0 => SyntheticEncoder::new(&MODE, false),
        1 => SyntheticEncoder::new(&MODE, true),
        _ => SyntheticEncoder::with_long_term(&MODE, interval),
    }
}

#[test]
fn a_refresh_is_answered_once() {
    for kind in 0..3 {
        let keyframes_only = kind == 1;
        for rtt in [ms(1), ms(30)] {
            let mut sim = Sim::new(50_000, rtt, 1);
            // The blocked frame is itself a long-term reference.
            sim.encoder = encoder(kind, 20);
            sim.down.blocked = Some(60);
            sim.still_after = 180;
            sim.run(s(4));
            sim.print("refresh");
            let pairs = sim.delivered.windows(2).map(|w| (w[0].frame, w[1].frame));
            let jumps: Vec<_> = pairs.filter(|(a, b)| a + 1 != *b).collect();
            println!("  jumps {jumps:?}");
            // One jump, over the blocked frame and those that needed it.
            let [(59, refresh)] = jumps[..] else {
                panic!("{jumps:?}");
            };
            let expected = match keyframes_only {
                true => vec![0, refresh],
                false => vec![0],
            };
            assert_eq!(sim.keyframes(), expected);
            assert_eq!(sim.refreshed, [0, refresh]);
            assert_eq!(sim.delivered.last().unwrap().frame, 179);
        }
    }
}

/// The only long-term reference is so old that the viewer has forgotten it.
#[test]
fn a_reference_that_the_viewer_lost_ends_in_one_keyframe() {
    let mut sim = Sim::new(5_000, ms(1), 1);
    sim.encoder = encoder(2, 10_000);
    sim.down.blocked = Some(1_100);
    sim.still_after = 1_200;
    sim.run(s(21));
    sim.print("old reference");
    // One answer from the old frame, then the keyframe.
    let [0, failed, refresh] = sim.refreshed[..] else {
        panic!("{:?}", sim.refreshed);
    };
    assert_eq!(refresh, failed + 1);
    assert_eq!(sim.keyframes(), [0, refresh]);
    let shown = sim.delivered.iter().map(|d| d.frame);
    assert!(shown.eq((0..1_100).chain(refresh..1_200)));
}

/// Whatever happened before, a good link brings the picture back.
#[test]
fn the_stream_survives_bad_links() {
    for seed in 0..18 {
        let mut random = Link::new(Duration::ZERO, seed);
        let mut up_to = |limit: f64| random.random() * limit;
        let rtt = Duration::from_secs_f64(up_to(0.1));
        let mut sim = Sim::new(50_000, rtt, seed);
        sim.encoder = encoder(seed % 3, 1 + (seed as u32 * 7) % 60);
        for step in 1..=8 {
            for link in [&mut sim.down, &mut sim.up] {
                link.loss = up_to(0.3);
                link.jitter = Duration::from_secs_f64(up_to(0.01));
                link.kbps = 3_000.0 + up_to(60_000.0);
                let start = sim.now + Duration::from_secs_f64(up_to(0.5));
                link.outage = start..start + Duration::from_secs_f64(up_to(1.0));
            }
            sim.run(ms(500) * step);
        }
        for link in [&mut sim.down, &mut sim.up] {
            link.loss = 0.0;
            link.jitter = Duration::ZERO;
            link.kbps = 200_000.0;
            link.outage = Duration::ZERO..Duration::ZERO;
        }
        sim.run(s(6));
        sim.print(&format!("bad link {seed}"));
        let good = sim.delivered.iter().find(|d| d.capture >= s(4));
        let back = good.unwrap().at - s(4);
        println!("  round trip {rtt:?}, back after {back:?}");
        assert!(back < ms(700), "{back:?}");
        assert!(sim.longest_freeze(s(5)) < ms(50));
    }
}

/// Random bytes, well formed packets with extreme values, and real traffic
/// with random changes, in both directions.
#[test]
fn hostile_datagrams_neither_panic_nor_exhaust_memory() {
    let mut random = Link::new(Duration::ZERO, 7);
    let mut below = |n: usize| (random.random() * n as f64) as usize;
    let (mut peak, mut delivered) = (0, 0);
    for seed in 0..100 {
        let mut sim = Sim::new(50_000, ms(1), seed);
        // Extreme frame numbers move the window on, and everything else is
        // late; invented packets spoil real frames. Only some runs use them.
        let extreme = [0, 1, 2, 3, 63, 64, 65, u32::MAX - 1, u32::MAX];
        let extreme = &extreme[..if seed % 4 == 0 { 9 } else { 4 }];
        for round in 0..600_u32 {
            let now = Duration::from_micros(u64::from(round) * 50);
            if round % 100 == 0 && sim.sender.ready_for_frame() {
                sim.now = now;
                sim.capture();
            }
            let mut bytes = match below(8) {
                0 => (0..below(80)).map(|_| below(256) as u8).collect(),
                1 | 2 if seed % 2 == 0 => {
                    let mut any = || extreme[below(extreme.len())];
                    let header = packet::VideoHeader {
                        seq: any(),
                        sent_us: any(),
                        frame: any(),
                        capture_us: u64::from(any()) << 28,
                        reference: Some(any()).filter(|r| *r > 2),
                        len: 1 << (any() % 25),
                        shard_len: 1 << (any() % 11).max(1),
                        parity: any() as u16,
                        shard: any() as u16,
                    };
                    let shard = usize::from(header.shard);
                    let shard_len = usize::from(header.shard_len);
                    let payload = match shard + 1 == header.data() {
                        true => header.len as usize - shard * shard_len,
                        false => shard_len,
                    };
                    packet::encode(&MediaHeader::Video(header), &vec![7; payload])
                }
                _ => match sim.sender.poll(now) {
                    Next::Send(datagram) => datagram,
                    _ => continue,
                },
            };
            if below(6) == 0 && !bytes.is_empty() {
                // Mostly the header.
                let at = below(bytes.len().min(40));
                bytes[at] = below(256) as u8;
            }
            let _ = sim.receiver.datagram(now, &bytes);
            while sim.receiver.poll(now).is_some() {
                delivered += 1;
            }
            if let Some(feedback) = sim.receiver.feedback(now, ms(1)) {
                let mut bytes = feedback.encode(MAX_DATAGRAM);
                if below(3) == 0 {
                    let at = below(bytes.len());
                    bytes[at] = below(256) as u8;
                }
                if let Ok(feedback) = Feedback::decode(&bytes) {
                    sim.sender.feedback(now, &feedback, ms(1));
                }
            }
            assert!(sim.receiver.deadline(now) > now);
            peak = peak.max(sim.receiver.held_bytes());
            assert!(peak <= MAX_BYTES);
        }
    }
    println!("hostile: {delivered} frames delivered, at most {peak} bytes held");
    assert!(delivered > 100);
}

/// A peer that never completes a frame fills the budget and no more.
#[test]
fn unfinished_frames_stay_within_the_budget() {
    let mut receiver = Receiver::new(&MODE);
    let mut peak = 0;
    for shard in 0..250 {
        for frame in 0..8 {
            let header = packet::VideoHeader {
                seq: 0,
                sent_us: 0,
                frame,
                capture_us: 0,
                reference: None,
                len: 250 * 60_000 + 1,
                shard_len: 60_000,
                parity: 0,
                shard,
            };
            let datagram = packet::encode(&MediaHeader::Video(header), &[0; 60_000]);
            receiver.datagram(Duration::ZERO, &datagram).unwrap();
            peak = peak.max(receiver.held_bytes());
        }
    }
    assert!(peak > MAX_BYTES - 60_100 && peak <= MAX_BYTES, "{peak}");
}
