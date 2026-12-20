use super::*;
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
}

/// The test daemon's default sink is a null sink; this reads its monitor.
const MONITOR: &CStr = c"media.type = Audio, media.category = Capture, \
    stream.capture.sink = true, node.name = wsf-test-monitor";

fn count(what: &str) -> usize {
    std::fs::read_dir(format!("/proc/self/{what}"))
        .unwrap()
        .count()
}

/// Plays a tone into the null sink of a private daemon and reads it back
/// from that sink's monitor; then opens the microphone, which no source
/// feeds, and opens and closes the output again and again.
#[test]
#[ignore = "needs a private PipeWire: run scripts/linux-pipewire-test.sh"]
fn sound_through_the_null_sink_of_a_private_daemon() {
    if std::env::var("WSF_PIPEWIRE_TESTS").as_deref() != Ok("1") {
        eprintln!("skipped: run scripts/linux-pipewire-test.sh");
        return;
    }
    let host = audio_host().unwrap();
    assert_eq!(host.sources(), [AudioSource::Microphone]);
    let refused = host.capture(AudioSource::System, Box::new(|_, _| {}), Box::new(|_| {}));
    assert!(matches!(refused, Err(Error::Unsupported(_))));

    // 1 kHz at 0.25 on the left, inverted at 0.1 on the right.
    let mut n = 0u64;
    let fill: OutputFn = Box::new(move |format, out| {
        assert_eq!(
            format,
            AudioFormat {
                rate: RATE,
                channels: 2
            }
        );
        for frame in out.as_chunks_mut::<2>().0 {
            let s = 0.25 * (std::f64::consts::TAU * 1000.0 * n as f64 / 48_000.0).sin() as f32;
            *frame = [s, -0.4 * s];
            n += 1;
        }
    });
    let output = host
        .output(fill, Box::new(|e| panic!("output: {e}")))
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let chunk: CaptureFn = Box::new(move |format, samples| {
        let _ = tx.send((format, samples.to_vec()));
    });
    let monitor = capture(MONITOR, 2, chunk, Box::new(|e| panic!("monitor: {e}"))).unwrap();
    // Silence comes first, until the links are made; then the tone.
    let (started, mut heard) = (Instant::now(), Vec::new());
    while heard.len() < 2 * 48_000 {
        assert!(started.elapsed() < Duration::from_secs(20), "no tone");
        let (format, samples) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            format,
            AudioFormat {
                rate: RATE,
                channels: 2
            }
        );
        assert!(samples.iter().all(|s| s.is_finite()));
        if heard.is_empty() && samples.iter().all(|s| s.abs() < 0.01) {
            continue;
        }
        heard.extend(samples);
    }
    drop(monitor);
    drop(output);
    // Skip the start of the tone; then left is a sine of 0.25 and right its
    // inverse at 0.1, so a swap of the channels shows.
    let heard = &heard[2 * 4800..];
    let power = heard.iter().step_by(2).map(|s| s * s).sum::<f32>() / (heard.len() / 2) as f32;
    let amplitude = (2.0 * power).sqrt();
    let inverse = heard
        .as_chunks::<2>()
        .0
        .iter()
        .all(|[l, r]| (0.4 * l + r).abs() < 1e-3);
    println!("monitor: amplitude {amplitude:.4}, right -0.4 times left: {inverse}");
    assert!((amplitude - 0.25).abs() < 0.01, "{amplitude}");
    assert!(inverse);
    let crossings = heard
        .iter()
        .step_by(2)
        .collect::<Vec<_>>()
        .windows(2)
        .filter(|w| *w[0] < 0.0 && *w[1] >= 0.0)
        .count();
    let seconds = heard.len() as f64 / 2.0 / 48_000.0;
    let hz = crossings as f64 / seconds;
    assert!((hz - 1000.0).abs() < 5.0, "{hz} Hz");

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
        assert_eq!(
            format,
            AudioFormat {
                rate: RATE,
                channels: 1
            }
        );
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
