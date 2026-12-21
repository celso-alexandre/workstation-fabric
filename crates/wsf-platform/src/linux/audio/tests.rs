use super::*;
use std::f64::consts::TAU;
use std::mem::{offset_of, size_of};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[test]
fn only_whole_frames_inside_the_mapping_are_read_and_empty_ones_are_silence() {
    let chunk = |offset, size, flags| Chunk {
        offset,
        size,
        stride: 8,
        flags,
    };
    assert_eq!(captured(&chunk(16, 80, 0), 96, 8), Some((16..96, false)));
    // The offset counts modulo the mapping, as SPA says.
    assert_eq!(
        captured(&chunk(96 + 16, 80, 0), 96, 8),
        Some((16..96, false))
    );
    // A chunk marked empty is silence of its length.
    assert_eq!(captured(&chunk(16, 80, 2), 96, 8), Some((16..96, true)));
    for (bad, mapped) in [
        (chunk(16, 80, 0), 95),        // beyond the mapping
        (chunk(16, 79, 0), 96),        // not whole frames
        (chunk(16, 80, 1), 96),        // corrupted
        (chunk(u32::MAX, 80, 0), 96),  // an offset that overflows
        (chunk(0, u32::MAX, 0), 4096), // a size beyond it
        (chunk(0, 8, 0), 0),           // nothing mapped
    ] {
        assert_eq!(captured(&bad, mapped, 8), None, "{bad:?} {mapped}");
    }
}

#[test]
fn an_output_gives_what_is_asked_within_the_buffer() {
    assert_eq!(frames_to_give(256, 8192, 8), 256);
    assert_eq!(frames_to_give(4096, 8192, 8), 1024);
    // Older PipeWire asks nothing: 10 ms.
    assert_eq!(frames_to_give(0, 8192, 8), DEFAULT_FRAMES);
    assert_eq!(frames_to_give(0, 800, 8), 100);
    // Never more than the samples reserved when the stream opened, so the
    // real-time thread does not allocate.
    assert_eq!(frames_to_give(16_384, 1 << 20, 8), MAX_FRAMES);
}

/// Sizes and offsets that gcc 15.2 printed for the headers of PipeWire
/// 1.6.2 on x86_64 (`struct spa_interface`, `pw_core_methods`,
/// `pw_registry_methods`, `pw_registry_events`, `pw_node_methods`,
/// `pw_node_events`, `pw_node_info`, `spa_dict`, `spa_dict_item`).
#[test]
fn registry_structs_are_laid_out_as_in_c() {
    use registry::*;
    assert_eq!(size_of::<Interface>(), 32);
    assert_eq!(offset_of!(Interface, version), 8);
    assert_eq!(offset_of!(Interface, funcs), 16);
    assert_eq!(offset_of!(Interface, data), 24);
    assert_eq!(size_of::<CoreMethods>(), 72);
    assert_eq!(offset_of!(CoreMethods, get_registry), 48);
    assert_eq!(offset_of!(CoreMethods, create_object), 56);
    assert_eq!(offset_of!(CoreMethods, destroy), 64);
    assert_eq!(size_of::<RegistryMethods>(), 32);
    assert_eq!(offset_of!(RegistryMethods, add_listener), 8);
    assert_eq!(offset_of!(RegistryMethods, bind), 16);
    assert_eq!(offset_of!(RegistryMethods, destroy), 24);
    assert_eq!(size_of::<RegistryEvents>(), 24);
    assert_eq!(offset_of!(RegistryEvents, global), 8);
    assert_eq!(offset_of!(RegistryEvents, global_remove), 16);
    assert_eq!(size_of::<NodeMethods>(), 48);
    assert_eq!(offset_of!(NodeMethods, add_listener), 8);
    assert_eq!(offset_of!(NodeMethods, send_command), 40);
    assert_eq!(size_of::<NodeEvents>(), 24);
    assert_eq!(offset_of!(NodeEvents, info), 8);
    assert_eq!(offset_of!(NodeEvents, param), 16);
    assert_eq!(size_of::<NodeInfo>(), 72);
    assert_eq!(offset_of!(NodeInfo, change_mask), 16);
    assert_eq!(offset_of!(NodeInfo, state), 32);
    assert_eq!(offset_of!(NodeInfo, error), 40);
    assert_eq!(offset_of!(NodeInfo, props), 48);
    assert_eq!(offset_of!(NodeInfo, n_params), 64);
    assert_eq!(size_of::<Dict>(), 16);
    assert_eq!(offset_of!(Dict, n_items), 4);
    assert_eq!(offset_of!(Dict, items), 8);
    assert_eq!(size_of::<DictItem>(), 16);
    assert_eq!(offset_of!(DictItem, value), 8);
}

/// The test daemon's default sink is a null sink; this reads its monitor.
const MONITOR: &CStr = c"media.type = Audio, media.category = Capture, \
    stream.capture.sink = true, node.name = wsf-test-monitor";
/// A separate client that records the virtual microphone.
const RECORDER: &CStr = c"media.type = Audio, media.category = Capture, \
    target.object = wsf-virtual-microphone, node.name = wsf-test-recorder";
/// An output of this process into the filter of the system sound test.
const FILTERED: &CStr = c"media.type = Audio, media.category = Playback, \
    node.name = wsf-filtered, target.object = wsf-test-filter";
/// Another process's output into a second filter, which `wsf` does not feed.
const OTHER_FILTERED: &CStr = c"media.type = Audio, media.category = Playback, \
    node.name = wsf-other-filtered, target.object = wsf-test-other-filter";

const STEREO: AudioFormat = AudioFormat {
    rate: RATE,
    channels: 2,
};
const MONO: AudioFormat = AudioFormat {
    rate: RATE,
    channels: 1,
};

fn count(what: &str) -> usize {
    std::fs::read_dir(format!("/proc/self/{what}"))
        .unwrap()
        .count()
}

fn enabled() -> bool {
    let on = std::env::var("WSF_PIPEWIRE_TESTS").as_deref() == Ok("1");
    if !on {
        eprintln!("skipped: run scripts/linux-pipewire-test.sh");
    }
    on
}

/// A sine of `hz` with the gain of each channel, in turn.
fn tone(hz: f64, gains: &'static [f32]) -> OutputFn {
    let mut n = 0u64;
    Box::new(move |format, out| {
        let channels = usize::from(format.channels);
        for frame in out.chunks_exact_mut(channels) {
            let s = (TAU * hz * n as f64 / f64::from(format.rate)).sin() as f32;
            for (sample, gain) in frame.iter_mut().zip(gains.iter().cycle()) {
                *sample = gain * s;
            }
            n += 1;
        }
    })
}

/// A capture's chunks, by channel.
fn chunks(expected: AudioFormat) -> (CaptureFn, mpsc::Receiver<Vec<f32>>) {
    let (tx, rx) = mpsc::channel();
    let chunk: CaptureFn = Box::new(move |format, samples| {
        assert_eq!(format, expected);
        assert!(samples.iter().all(|s| s.is_finite()));
        let _ = tx.send(samples.to_vec());
    });
    (chunk, rx)
}

/// Waits for sound, skips `skip` frames of it and returns the next
/// `frames`.
fn heard(rx: &mpsc::Receiver<Vec<f32>>, channels: usize, skip: usize, frames: usize) -> Vec<f32> {
    let (started, mut heard) = (Instant::now(), Vec::new());
    while heard.len() < (skip + frames) * channels {
        assert!(started.elapsed() < Duration::from_secs(20), "no sound");
        let samples = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        if heard.is_empty() && samples.iter().all(|s| s.abs() < 0.01) {
            continue;
        }
        heard.extend(samples);
    }
    heard[skip * channels..(skip + frames) * channels].to_vec()
}

/// Drops what arrived and returns the `frames` after the next `skip`.
fn next(rx: &mpsc::Receiver<Vec<f32>>, channels: usize, skip: usize, frames: usize) -> Vec<f32> {
    while rx.try_recv().is_ok() {}
    let mut got = Vec::new();
    while got.len() < (skip + frames) * channels {
        got.extend(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    }
    got[skip * channels..(skip + frames) * channels].to_vec()
}

/// The amplitude of a sine of `hz` in `channel`, fitted by least squares.
/// Over whole seconds, sines of whole hertz do not leak into each other.
fn amplitude(samples: &[f32], channels: usize, channel: usize, hz: f64) -> f64 {
    let (mut sin, mut cos, mut frames) = (0.0, 0.0, 0);
    for (n, frame) in samples.chunks_exact(channels).enumerate() {
        let phase = TAU * hz * n as f64 / 48_000.0;
        sin += f64::from(frame[channel]) * phase.sin();
        cos += f64::from(frame[channel]) * phase.cos();
        frames += 1;
    }
    2.0 * (sin * sin + cos * cos).sqrt() / frames as f64
}

/// A process that is killed when this goes.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(program: &str, args: &[&str]) -> Running {
    let child = Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|e| panic!("{program}: {e}"));
    Running(child)
}

fn pw_dump(pattern: Option<&str>) -> String {
    let output = Command::new("pw-dump").args(pattern).output().unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Waits until `pw-dump` shows `name` with `class`.
fn wait_for(name: &str, class: &str) -> String {
    let started = Instant::now();
    loop {
        let dump = pw_dump(Some(name));
        if dump.contains(&format!("\"media.class\": \"{class}\"")) {
            return dump;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "no {name}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The daemon reaches no device, and holds only the nodes that the test
/// started.
fn only_these_nodes(allowed: &[&str]) {
    let dump = pw_dump(None);
    assert!(!dump.contains("\"PipeWire:Interface:Device\""), "a device");
    let mut names: Vec<&str> = dump
        .split("\"node.name\": \"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect();
    names.sort_unstable();
    names.dedup();
    println!("nodes: {names:?}");
    for name in names {
        assert!(allowed.contains(&name), "an unexpected node: {name}");
    }
}

/// Plays a tone into the null sink of a private daemon and reads it back
/// from that sink's monitor; then opens the microphone, which no source
/// feeds, and opens and closes the output again and again.
#[test]
#[ignore = "needs a private PipeWire: run scripts/linux-pipewire-test.sh"]
fn sound_through_the_null_sink_of_a_private_daemon() {
    if !enabled() {
        return;
    }
    let host = audio_host().unwrap();
    assert_eq!(
        host.sources(),
        [AudioSource::System, AudioSource::Microphone]
    );

    // 1 kHz at 0.25 on the left, inverted at 0.1 on the right.
    let output = host
        .output(
            tone(1000.0, &[0.25, -0.1]),
            Box::new(|e| panic!("output: {e}")),
        )
        .unwrap();
    let (chunk, rx) = chunks(STEREO);
    let failed: FailedFn = Box::new(|e| panic!("monitor: {e}"));
    let monitor = capture(MONITOR, 2, Role::Plain, chunk, failed).unwrap();
    // Silence comes first, until the links are made; then the tone. Skip
    // its start; then left is a sine of 0.25 and right its inverse at 0.1,
    // so a swap of the channels shows.
    let heard = heard(&rx, 2, 4800, 48_000);
    drop(monitor);
    drop(output);
    let left = amplitude(&heard, 2, 0, 1000.0);
    let inverse = heard
        .as_chunks::<2>()
        .0
        .iter()
        .all(|[l, r]| (0.4 * l + r).abs() < 1e-3);
    println!("monitor: amplitude {left:.4}, right -0.4 times left: {inverse}");
    assert!((left - 0.25).abs() < 0.01, "{left}");
    assert!(inverse);

    // The microphone: nothing feeds it here, so the gaps are silence.
    let (tx, rx) = mpsc::channel();
    let chunk: CaptureFn = Box::new(move |format, samples| {
        let _ = tx.send((format, samples.len()));
    });
    let failed: FailedFn = Box::new(|e| panic!("microphone: {e}"));
    let microphone = host
        .capture(AudioSource::Microphone, chunk, failed)
        .unwrap();
    let mut frames = 0;
    while frames < 4800 {
        let (format, samples) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(format, MONO);
        frames += samples;
    }
    drop(microphone);

    let before = (count("fd"), count("task"));
    for _ in 0..20 {
        let fill: OutputFn = Box::new(|_, out| out.fill(0.0));
        drop(host.output(fill, Box::new(|_| {})).unwrap());
    }
    let after = (count("fd"), count("task"));
    println!("files and threads: {before:?}, after 20 outputs {after:?}");
    assert_eq!(before, after);
}

/// Another process: with `WSF_PIPEWIRE_TONE=default` it plays 440 Hz, 0.3
/// on the left and -0.15 on the right, through the same adapter, so its
/// stream is named `wsf-output` as this process's is; with `filter` it plays
/// 660 Hz, 0.2 and -0.1, into the second filter of the test. Started by
/// `system_sound_of_a_private_daemon`.
#[test]
#[ignore = "started by system_sound_of_a_private_daemon"]
fn tone_of_another_process() {
    let failed: FailedFn = Box::new(|e| panic!("tone: {e}"));
    let _output = match std::env::var("WSF_PIPEWIRE_TONE").as_deref() {
        Ok("default") => audio_host()
            .unwrap()
            .output(tone(440.0, &[0.3, -0.15]), failed)
            .unwrap(),
        Ok("filter") => {
            let (work, failure) = (
                Work::Output(tone(660.0, &[0.2, -0.1])),
                Failure::new(failed),
            );
            Box::new(Stream::open(OTHER_FILTERED, STEREO, work, failure, Role::Plain).unwrap())
        }
        _ => return,
    };
    std::thread::sleep(Duration::from_secs(100));
}

/// Starts `tone_of_another_process` in another process.
fn other_process(tone: &str) -> Running {
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "linux::audio::tests::tone_of_another_process",
        ])
        .env("WSF_PIPEWIRE_TONE", tone)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    Running(child)
}

/// The system sound holds another process's 440 Hz and not this process's
/// 1 kHz, which the sink's monitor shows is there. Then this process and a
/// third one play into a filter each, whose streams carry them into the
/// sink: the third one's 660 Hz is captured once, from its own stream, and
/// this process's 1 kHz still not.
#[test]
#[ignore = "needs a private PipeWire: run scripts/linux-pipewire-test.sh"]
fn system_sound_of_a_private_daemon() {
    if !enabled() {
        return;
    }
    let host = audio_host().unwrap();
    let _other = other_process("default");
    let ours = host
        .output(tone(1000.0, &[0.25]), Box::new(|e| panic!("output: {e}")))
        .unwrap();
    let (chunk, system) = chunks(STEREO);
    let failed: FailedFn = Box::new(|e| panic!("system sound: {e}"));
    let _system = host.capture(AudioSource::System, chunk, failed).unwrap();
    let (chunk, monitor) = chunks(STEREO);
    let failed: FailedFn = Box::new(|e| panic!("monitor: {e}"));
    let _monitor = capture(MONITOR, 2, Role::Plain, chunk, failed).unwrap();

    let check = |what: &str, captured: &[f32], heard: &[f32], l660_expected: f64| {
        let fit = |samples, channel, hz| amplitude(samples, 2, channel, hz);
        let (l440, r440) = (fit(captured, 0, 440.0), fit(captured, 1, 440.0));
        let (l660, r660) = (fit(captured, 0, 660.0), fit(captured, 1, 660.0));
        let (l1k, r1k) = (fit(captured, 0, 1000.0), fit(captured, 1, 1000.0));
        let sink = fit(heard, 0, 1000.0);
        println!(
            "{what}: system sound 440 Hz {l440:.4} left, {r440:.4} right; 660 Hz {l660:.4} left, \
             {r660:.4} right; 1 kHz {l1k:.5} left, {r1k:.5} right; 1 kHz in the sink's monitor \
             {sink:.4}"
        );
        assert!(
            (sink - 0.25).abs() < 0.01,
            "this process's tone is not in the sink"
        );
        assert!((l440 - 0.3).abs() < 0.01 && (r440 - 0.15).abs() < 0.01);
        let once = (l660 - l660_expected).abs() < 0.01 && (r660 - l660_expected / 2.0).abs() < 0.01;
        assert!(once, "the third process's tone not captured once");
        // The channels in their places: right is -0.5 times left.
        let inverse = captured.as_chunks::<2>().0.iter();
        assert!(inverse.clone().all(|[l, r]| (0.5 * l + r).abs() < 1e-3));
        assert!(l1k < 1e-3 && r1k < 1e-3, "this process's tone was captured");
    };
    let captured = heard(&system, 2, 4800, 48_000);
    check("direct", &captured, &next(&monitor, 2, 0, 48_000), 0.0);

    // Two filters (loopbacks with a sink of their own, link groups of two
    // nodes) whose streams play into the null sink, one fed by this process,
    // the other by a third one.
    let filter = |name: &str| {
        let capture = format!("media.class=Audio/Sink node.name={name}");
        let playback = format!("node.name={name}-out");
        let running = start(
            "pw-loopback",
            &[
                "--name",
                name,
                "--capture-props",
                &capture,
                "--playback-props",
                &playback,
            ],
        );
        wait_for(name, "Audio/Sink");
        running
    };
    let _filters = (filter("wsf-test-filter"), filter("wsf-test-other-filter"));
    drop(ours);
    let format = STEREO;
    let failed = Failure::new(Box::new(|e| panic!("filtered: {e}")));
    let work = Work::Output(tone(1000.0, &[0.25]));
    let _filtered = Stream::open(FILTERED, format, work, failed, Role::Plain).unwrap();
    let _third = other_process("filter");
    std::thread::sleep(Duration::from_secs(1));
    only_these_nodes(&[
        "Dummy-Driver",
        "wsf-test-sink",
        "wsf-output",
        "wsf-system",
        "wsf-test-monitor",
        "wsf-test-filter",
        "wsf-test-filter-out",
        "wsf-filtered",
        "wsf-test-other-filter",
        "wsf-test-other-filter-out",
        "wsf-other-filtered",
    ]);
    let captured = next(&system, 2, 4800, 48_000);
    check(
        "through a filter",
        &captured,
        &next(&monitor, 2, 0, 48_000),
        0.2,
    );
}

/// The virtual microphone is a source node; nothing fails while nobody
/// records, another client that records it gets its tone, and opening and
/// closing it leaves nothing behind.
#[test]
#[ignore = "needs a private PipeWire: run scripts/linux-pipewire-test.sh"]
fn virtual_microphone_of_a_private_daemon() {
    if !enabled() {
        return;
    }
    let host = audio_host().unwrap();
    assert_eq!(host.virtual_microphone(), VirtualMicrophone::Ready);
    let (tx, filled) = mpsc::channel();
    let mut tone = tone(1000.0, &[0.2]);
    let fill: OutputFn = Box::new(move |format, out| {
        assert_eq!(format, MONO);
        tone(format, out);
        let _ = tx.send(out.len());
    });
    let failed: FailedFn = Box::new(|e| panic!("virtual microphone: {e}"));
    let microphone = host.open_virtual_microphone(fill, failed).unwrap();
    let node = wait_for("wsf-virtual-microphone", "Audio/Source");
    let property = |key: &str| {
        node.lines()
            .find(|line| line.contains(&format!("\"{key}\"")))
            .map(str::trim)
            .unwrap_or("none")
            .to_owned()
    };
    println!(
        "virtual microphone: {}, {}, {}, {}",
        property("node.description"),
        property("priority.session"),
        property("node.want-driver"),
        property("node.driver-id")
    );
    // Nobody records: PipeWire 1.6.2 does not run it then (the core's ring
    // stays full), and nothing fails.
    std::thread::sleep(Duration::from_secs(1));
    let frames: usize = filled.try_iter().sum();
    println!("frames filled in 1 s while nobody records: {frames}");

    let (chunk, rx) = chunks(MONO);
    let failed: FailedFn = Box::new(|e| panic!("recorder: {e}"));
    let recorder = capture(RECORDER, 1, Role::Plain, chunk, failed).unwrap();
    let heard = heard(&rx, 1, 4800, 48_000);
    let frames: usize = filled.try_iter().sum();
    println!("frames filled while recorded: {frames}");
    drop(recorder);
    drop(microphone);
    let level = amplitude(&heard, 1, 0, 1000.0);
    println!("recorded from the virtual microphone: 1 kHz at {level:.4}");
    assert!((level - 0.2).abs() < 0.01, "{level}");

    let before = (count("fd"), count("task"));
    for _ in 0..20 {
        let fill: OutputFn = Box::new(|_, out| out.fill(0.0));
        drop(
            host.open_virtual_microphone(fill, Box::new(|_| {}))
                .unwrap(),
        );
    }
    let after = (count("fd"), count("task"));
    println!("files and threads: {before:?}, after 20 virtual microphones {after:?}");
    assert_eq!(before, after);
}

/// A default source that is the virtual microphone ends the microphone
/// capture, which would send a peer its own sound back.
#[test]
#[ignore = "needs a private PipeWire: run scripts/linux-pipewire-test.sh"]
fn microphone_loop_of_a_private_daemon() {
    if !enabled() {
        return;
    }
    let host = audio_host().unwrap();
    let fill: OutputFn = Box::new(|_, out| out.fill(0.0));
    let failed: FailedFn = Box::new(|e| panic!("virtual microphone: {e}"));
    let _virtual = host.open_virtual_microphone(fill, failed).unwrap();
    wait_for("wsf-virtual-microphone", "Audio/Source");
    let set = Command::new("pw-metadata")
        .args([
            "0",
            "default.configured.audio.source",
            r#"{ "name": "wsf-virtual-microphone" }"#,
        ])
        .output()
        .unwrap();
    assert!(set.status.success());
    let default = || {
        let metadata = Command::new("pw-metadata").arg("0").output().unwrap();
        String::from_utf8_lossy(&metadata.stdout)
            .contains(r#"'default.audio.source' value:'{"name":"wsf-virtual-microphone"}'"#)
    };
    let started = Instant::now();
    while !default() {
        assert!(started.elapsed() < Duration::from_secs(10), "no default");
        std::thread::sleep(Duration::from_millis(100));
    }

    let (tx, rx) = mpsc::channel();
    let failed: FailedFn = Box::new(move |e| {
        let _ = tx.send(e.to_string());
    });
    let _microphone = host
        .capture(AudioSource::Microphone, Box::new(|_, _| {}), failed)
        .unwrap();
    let why = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    println!("the microphone ended: {why}");
    assert!(why.ends_with(LOOP), "{why}");
}
