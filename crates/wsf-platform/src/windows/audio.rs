//! Audio through WASAPI (D50): system audio by process loopback that leaves
//! out this process and its children, the default microphone and the default
//! output. Each stream is shared mode, event driven, converted by Windows to
//! 48 kHz float (`AUTOCONVERTPCM`), on a thread of its own with COM and the
//! MMCSS task "Pro Audio".
//!
//! Verification: the output has played a peer's music (2026-12-21); the
//! captures are compiled, never run. The pure helpers are unit-tested; the live
//! test needs `WSF_LIVE_AUDIO_TESTS=1`.

use std::mem::ManuallyDrop;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync, EDataFlow,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
    WaitForSingleObject,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HRESULT, IUnknown, Interface, Ref, implement, w};
use wsf_core::audio::{
    AudioFormat, AudioHost, AudioSource, AudioStream, CaptureFn, FailedFn, Gaps, OutputFn,
    VirtualMicrophone,
};
use wsf_core::{Error, Result};

use crate::steady::{Delivery, Failure, Steady};

/// The first Windows build with process loopback: Windows Server 2022, and
/// every Windows 11. No desktop release of Windows 10 has it.
const PROCESS_LOOPBACK_BUILD: u32 = 20348;
const RATE: u32 = 48_000;
/// The device's buffer: 20 ms in units of 100 ns.
const BUFFER: i64 = 200_000;
/// A wait for the device's event that lasts this long without one counts as
/// quiet (the shared-mode period is 10 ms), and the stop flag is read.
const WAIT: Duration = Duration::from_millis(20);
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

fn audio_error(what: &str) -> impl Fn(windows::core::Error) -> Error + '_ {
    move |e| match e.code() {
        AUDCLNT_E_DEVICE_INVALIDATED => Error::Audio(format!("{what}: the audio device is gone")),
        _ => Error::Audio(format!("{what}: {e}")),
    }
}

/// WASAPI, with system audio only where process loopback exists.
pub fn audio_host() -> Result<Box<dyn AudioHost>> {
    let loopback = build_number().is_some_and(process_loopback);
    Ok(Box::new(Host { loopback }))
}

/// Whether this build of Windows has process loopback. Without it, only
/// loopback of a whole device exists, which would capture what `wsf` plays.
fn process_loopback(build: u32) -> bool {
    build >= PROCESS_LOOPBACK_BUILD
}

/// The build of Windows, from the registry: unlike the version calls it is
/// not changed by compatibility settings.
fn build_number() -> Option<u32> {
    let mut text = [0u16; 32];
    let mut size = std::mem::size_of_val(&text) as u32;
    // SAFETY: constant strings, and a buffer of `size` bytes that the call
    // fills with a terminated string.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let length = (size as usize / 2).min(text.len());
    let text = String::from_utf16_lossy(&text[..length]);
    text.trim_end_matches('\0').trim().parse().ok()
}

/// 48 kHz float, interleaved.
fn wave_format(channels: u16) -> WAVEFORMATEX {
    let block = 4 * channels;
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
        nChannels: channels,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * u32::from(block),
        nBlockAlign: block,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}

/// Samples from the bytes of a device's buffer, which need not be aligned.
/// A packet marked silent is zeros of its length.
fn samples(bytes: &[u8], silent: bool, out: &mut Vec<f32>) {
    out.clear();
    match silent {
        true => out.resize(bytes.len() / 4, 0.0),
        false => out.extend(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b)),
        ),
    }
}

/// Writes samples into the bytes of a device's buffer.
fn write(samples: &[f32], out: &mut [u8]) {
    for (out, sample) in out.as_chunks_mut::<4>().0.iter_mut().zip(samples) {
        *out = sample.to_le_bytes();
    }
}

struct Host {
    loopback: bool,
}

impl AudioHost for Host {
    fn virtual_microphone(&self) -> VirtualMicrophone {
        VirtualMicrophone::Unsupported(
            "Windows needs a signed audio driver for it, which wsf does not have".into(),
        )
    }

    fn sources(&self) -> Vec<AudioSource> {
        match self.loopback {
            true => vec![AudioSource::System, AudioSource::Microphone],
            false => vec![AudioSource::Microphone],
        }
    }

    fn capture(
        &self,
        source: AudioSource,
        chunk: CaptureFn,
        failed: FailedFn,
    ) -> Result<AudioStream> {
        let channels = match source {
            AudioSource::System if !self.loopback => {
                return Err(Error::Unsupported(format!(
                    "system audio before Windows build {PROCESS_LOOPBACK_BUILD}"
                )));
            }
            AudioSource::System => 2,
            AudioSource::Microphone => 1,
        };
        // The MMCSS thread only hands on; a thread of `wsf` encodes (D52).
        let format = AudioFormat {
            rate: RATE,
            channels,
        };
        let failure = Failure::new(failed);
        let (steady, delivery) = Steady::passthrough(format, chunk, failure.clone())?;
        let open = move || open_capture(source, channels);
        let run = move |capture: Capture, stop: &AtomicBool| capture.run(&delivery, stop);
        let failed: FailedFn = Box::new(move |e| failure.fail(e));
        let worker = Worker::start("wsf-audio-capture", open, run, failed)?;
        Ok(Box::new(Captured {
            _worker: worker,
            _steady: steady,
        }))
    }

    fn output(&self, fill: OutputFn, failed: FailedFn) -> Result<AudioStream> {
        let run = move |output: Output, stop: &AtomicBool| output.run(fill, stop);
        Ok(Box::new(Worker::start(
            "wsf-audio-output",
            open_output,
            run,
            failed,
        )?))
    }
}

/// A capture: the device's thread stops before the one that hands on.
struct Captured {
    _worker: Worker,
    _steady: Steady,
}

/// A stream on a thread of its own. Dropping it stops the thread and waits
/// for it; no callback runs after that.
struct Worker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Opens a stream with `open` on a new thread with COM and MMCSS, then
    /// runs it with `run` until stopped. Returns once it is open, or with the
    /// error of opening. An error or a panic while running goes to `failed`.
    fn start<S: 'static>(
        name: &str,
        open: impl FnOnce() -> Result<S> + Send + 'static,
        run: impl FnOnce(S, &AtomicBool) -> Result<()> + Send + 'static,
        failed: FailedFn,
    ) -> Result<Worker> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (opened_tx, opened) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let com = Com::init();
                let _task = ProAudio::join();
                let stream = match com.and_then(|_com| open().map(|stream| (_com, stream))) {
                    Ok(stream) => {
                        let _ = opened_tx.send(Ok(()));
                        stream
                    }
                    Err(e) => {
                        let _ = opened_tx.send(Err(e));
                        return;
                    }
                };
                let (_com, stream) = stream;
                let ran = catch_unwind(AssertUnwindSafe(|| run(stream, &stopped)));
                let ran =
                    ran.unwrap_or_else(|_| Err(Error::Audio("a panic on the audio thread".into())));
                if let Err(e) = ran
                    && !stopped.load(Ordering::SeqCst)
                {
                    failed(e);
                }
            })?;
        let worker = Worker {
            stop,
            thread: Some(thread),
        };
        match opened.recv() {
            Ok(Ok(())) => Ok(worker),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(Error::Audio("the audio thread ended".into())),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// COM on this thread, multithreaded, until dropped.
struct Com;

impl Com {
    fn init() -> Result<Com> {
        // SAFETY: no reserved pointer; undone by `drop` on the same thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(audio_error("starting COM"))?;
        Ok(Com)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: balances the successful `CoInitializeEx` of `init`, after
        // every COM object of this thread is gone (they are dropped first).
        unsafe { CoUninitialize() };
    }
}

/// This thread in the MMCSS task "Pro Audio", where Windows has it.
struct ProAudio(HANDLE);

impl ProAudio {
    fn join() -> Option<ProAudio> {
        let mut index = 0;
        // SAFETY: a constant task name and a valid out pointer.
        let handle = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut index) };
        handle.ok().map(ProAudio)
    }
}

impl Drop for ProAudio {
    fn drop(&mut self) {
        // SAFETY: the handle of `join`, on the same thread.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

/// An event that the device sets when it has data or room.
struct Event(HANDLE);

impl Event {
    fn new() -> Result<Event> {
        // SAFETY: no attributes and no name: a new auto-reset event.
        let event = unsafe { CreateEventW(None, false, false, None) };
        event.map(Event).map_err(audio_error("creating an event"))
    }

    /// Whether the event came within `WAIT`.
    fn wait(&self) -> bool {
        let millis = WAIT.as_millis() as u32;
        // SAFETY: an event that this owns.
        unsafe { WaitForSingleObject(self.0, millis) == WAIT_OBJECT_0 }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle of `new`, closed once, after the client that
        // sets it is gone (it is declared after the client).
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The client of the default endpoint of `flow`.
fn default_client(flow: EDataFlow) -> Result<IAudioClient> {
    let what = "opening the default device";
    // SAFETY: the documented class of the enumerator, on a COM thread.
    let devices: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(audio_error(what))?;
    // SAFETY: COM calls on interfaces this thread owns.
    unsafe {
        let device = devices
            .GetDefaultAudioEndpoint(flow, eConsole)
            .map_err(audio_error(what))?;
        device.Activate(CLSCTX_ALL, None).map_err(audio_error(what))
    }
}

/// Learns when an asynchronous activation is done.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(mpsc::SyncSender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let _ = self.0.try_send(());
        Ok(())
    }
}

/// A client of the process loopback device that captures everything except
/// this process and its children.
fn loopback_client() -> Result<IAudioClient> {
    let what = "opening process loopback";
    let params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: std::process::id(),
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    let blob = BLOB {
        cbSize: std::mem::size_of_val(&params) as u32,
        pBlobData: (&raw const params).cast_mut().cast(),
    };
    let variant = PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 { blob },
            }),
        },
    };
    let (done, finished) = mpsc::sync_channel(1);
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(done).into();
    // SAFETY: a constant device path, the IID of the requested interface, and
    // a variant that points to `params`; both live until the activation is
    // done, which this waits for.
    let operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&variant),
            &handler,
        )
    }
    .map_err(audio_error(what))?;
    finished
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| Error::Audio(format!("{what}: no answer")))?;
    let (mut result, mut client) = (HRESULT(0), None::<IUnknown>);
    // SAFETY: the operation completed; two valid out pointers.
    unsafe { operation.GetActivateResult(&mut result, &mut client) }.map_err(audio_error(what))?;
    result.ok().map_err(audio_error(what))?;
    let client = client.ok_or_else(|| Error::Audio(format!("{what}: no client")))?;
    client.cast().map_err(audio_error(what))
}

/// Initializes a shared, event-driven client for 48 kHz float of `channels`.
fn initialize(client: &IAudioClient, flags: u32, channels: u16) -> Result<Event> {
    let format = wave_format(channels);
    let flags = flags
        | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    let event = Event::new()?;
    // SAFETY: a format that lives during the call, and an event that lives
    // longer than the client (the client is dropped first).
    unsafe {
        let shared = AUDCLNT_SHAREMODE_SHARED;
        let initialized = client.Initialize(shared, flags, BUFFER, 0, &format, None);
        initialized.map_err(audio_error("starting the audio stream"))?;
        let set = client.SetEventHandle(event.0);
        set.map_err(audio_error("starting the audio stream"))?;
    }
    Ok(event)
}

struct Capture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: Event,
    format: AudioFormat,
}

fn open_capture(source: AudioSource, channels: u16) -> Result<Capture> {
    let (client, flags) = match source {
        AudioSource::System => (loopback_client()?, AUDCLNT_STREAMFLAGS_LOOPBACK),
        AudioSource::Microphone => (default_client(eCapture)?, 0),
    };
    let event = initialize(&client, flags, channels)?;
    // SAFETY: COM calls on an initialized client of this thread.
    let capture = unsafe {
        let capture = client.GetService::<IAudioCaptureClient>();
        let capture = capture.map_err(audio_error("starting the capture"))?;
        client
            .Start()
            .map_err(audio_error("starting the capture"))?;
        capture
    };
    let format = AudioFormat {
        rate: RATE,
        channels,
    };
    Ok(Capture {
        client,
        capture,
        event,
        format,
    })
}

impl Capture {
    /// Hands every packet on until stopped, and silence for the time the
    /// device gives nothing, for a skipped part and for silent packets.
    fn run(self, delivery: &Delivery, stop: &AtomicBool) -> Result<()> {
        let error = audio_error("capturing");
        let channels = usize::from(self.format.channels);
        let block = channels * 4;
        let start = Instant::now();
        let mut gaps = Gaps::new(RATE, WAIT);
        let (mut buffer, mut zeros) = (Vec::new(), Vec::new());
        let mut dropped = 0u64;
        let mut hand = |samples: &[f32]| {
            if !samples.is_empty() && !delivery.deliver(samples) {
                dropped += samples.len() as u64;
                tracing::debug!(
                    "audio capture: a full ring dropped {} samples, {dropped} so far",
                    samples.len()
                );
            }
        };
        while !stop.load(Ordering::SeqCst) {
            self.event.wait();
            let mut delivered = false;
            loop {
                // SAFETY: COM calls on the started capture client of this
                // thread. `GetBuffer` lends `frames` frames of `block` bytes
                // until `ReleaseBuffer`; they are copied before that.
                let packet = unsafe {
                    if self.capture.GetNextPacketSize().map_err(&error)? == 0 {
                        break;
                    }
                    let (mut data, mut frames, mut flags, mut position) =
                        (std::ptr::null_mut(), 0, 0, 0);
                    self.capture
                        .GetBuffer(
                            &mut data,
                            &mut frames,
                            &mut flags,
                            Some(&mut position),
                            None,
                        )
                        .map_err(&error)?;
                    let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                    let length = frames as usize * block;
                    let bytes = match data.is_null() {
                        true => &[][..],
                        false => std::slice::from_raw_parts(data, length),
                    };
                    samples(bytes, silent || data.is_null(), &mut buffer);
                    buffer.resize(frames as usize * usize::from(self.format.channels), 0.0);
                    self.capture.ReleaseBuffer(frames).map_err(&error)?;
                    let skipped = flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0;
                    (frames as usize, position, skipped)
                };
                let (frames, position, skipped) = packet;
                let before = gaps.packet(start.elapsed(), Some(position), frames, skipped);
                if skipped {
                    tracing::debug!("audio capture: a discontinuity, {before} frames filled");
                }
                zeros.resize(before * channels, 0.0);
                hand(&zeros);
                hand(&buffer);
                delivered = true;
            }
            if !delivered {
                zeros.resize(gaps.quiet(start.elapsed()) * channels, 0.0);
                hand(&zeros);
            }
        }
        // SAFETY: the client of this thread, stopped once.
        let _ = unsafe { self.client.Stop() };
        Ok(())
    }
}

struct Output {
    client: IAudioClient,
    render: IAudioRenderClient,
    event: Event,
    /// The device's buffer in frames.
    size: u32,
    format: AudioFormat,
}

fn open_output() -> Result<Output> {
    let client = default_client(eRender)?;
    let event = initialize(&client, 0, 2)?;
    let error = audio_error("starting the output");
    // SAFETY: COM calls on an initialized client of this thread. The first
    // buffer is lent for `size` frames and given back at once as silence.
    let (render, size) = unsafe {
        let render = client.GetService::<IAudioRenderClient>().map_err(&error)?;
        let size = client.GetBufferSize().map_err(&error)?;
        render.GetBuffer(size).map_err(&error)?;
        let silent = AUDCLNT_BUFFERFLAGS_SILENT.0 as u32;
        render.ReleaseBuffer(size, silent).map_err(&error)?;
        client.Start().map_err(&error)?;
        (render, size)
    };
    let format = AudioFormat {
        rate: RATE,
        channels: 2,
    };
    Ok(Output {
        client,
        render,
        event,
        size,
        format,
    })
}

impl Output {
    /// Fills the room in the device's buffer from `fill` until stopped.
    fn run(self, mut fill: OutputFn, stop: &AtomicBool) -> Result<()> {
        let error = audio_error("playing");
        let channels = usize::from(self.format.channels);
        let mut buffer = Vec::new();
        while !stop.load(Ordering::SeqCst) {
            self.event.wait();
            // SAFETY: COM calls on the started client of this thread.
            let padding = unsafe { self.client.GetCurrentPadding() }.map_err(&error)?;
            let room = self.size.saturating_sub(padding);
            if room == 0 {
                continue;
            }
            buffer.resize(room as usize * channels, 0.0);
            fill(self.format, &mut buffer);
            // SAFETY: `GetBuffer` lends room for `room` frames of `channels`
            // floats until `ReleaseBuffer`, written before that.
            unsafe {
                let data = self.render.GetBuffer(room).map_err(&error)?;
                let out = std::slice::from_raw_parts_mut(data, buffer.len() * 4);
                write(&buffer, out);
                self.render.ReleaseBuffer(room, 0).map_err(&error)?;
            }
        }
        // SAFETY: the client of this thread, stopped once.
        let _ = unsafe { self.client.Stop() };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn process_loopback_needs_build_20348() {
        assert!(!process_loopback(19045), "Windows 10 22H2");
        assert!(!process_loopback(20347));
        assert!(process_loopback(20348), "Windows Server 2022");
        assert!(process_loopback(22631), "Windows 11 23H2");
        // The registry gives this PC's build: Windows 10 or later.
        assert!(build_number().is_some_and(|build| build >= 10_240));
    }

    #[test]
    fn the_format_is_48_khz_float() {
        let stereo = wave_format(2);
        let (tag, channels, rate) = (stereo.wFormatTag, stereo.nChannels, stereo.nSamplesPerSec);
        assert_eq!((tag, channels, rate), (3, 2, 48_000));
        let (bits, block, bytes) = (
            stereo.wBitsPerSample,
            stereo.nBlockAlign,
            stereo.nAvgBytesPerSec,
        );
        assert_eq!((bits, block, bytes), (32, 8, 384_000));
        let mono = wave_format(1);
        let (block, bytes, extra) = (mono.nBlockAlign, mono.nAvgBytesPerSec, mono.cbSize);
        assert_eq!((block, bytes, extra), (4, 192_000, 0));
    }

    /// A panic while a stream runs reaches `failed`, so the node replaces the
    /// stream; before, the thread ended and a dead output stayed. Opens no
    /// device: COM and MMCSS only.
    #[test]
    fn a_panic_while_running_is_a_failure() {
        let (tx, rx) = mpsc::channel();
        let failed: FailedFn = Box::new(move |e| {
            let _ = tx.send(e.to_string());
        });
        let run = |(), _: &AtomicBool| -> Result<()> { panic!("a bug") };
        let _worker = Worker::start("wsf-test", || Ok(()), run, failed).unwrap();
        let why = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(why, "audio error: a panic on the audio thread");
    }

    #[test]
    fn samples_cross_unaligned_buffers() {
        let values = [0.5f32, -1.0, 0.25];
        let mut bytes = [0u8; 13];
        write(&values, &mut bytes[1..]);
        let mut out = Vec::new();
        samples(&bytes[1..], false, &mut out);
        assert_eq!(out, values);
        samples(&bytes[1..], true, &mut out);
        assert_eq!(out, [0.0; 3]);
    }

    /// Opens every source and the output for about a second each and checks
    /// that samples flow. It plays a quiet tone and records.
    #[test]
    #[ignore = "plays and records sound: needs WSF_LIVE_AUDIO_TESTS=1"]
    fn live_audio_endpoints() {
        if std::env::var("WSF_LIVE_AUDIO_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set WSF_LIVE_AUDIO_TESTS=1 on a machine nobody uses");
            return;
        }
        let host = audio_host().unwrap();
        let played = Arc::new(Mutex::new(0usize));
        let counted = played.clone();
        let mut phase = 0.0f32;
        let fill: OutputFn = Box::new(move |format, out| {
            for frame in out.chunks_exact_mut(usize::from(format.channels)) {
                phase += std::f32::consts::TAU * 440.0 / format.rate as f32;
                frame.fill(0.01 * phase.sin());
            }
            *counted.lock().unwrap() += out.len();
        });
        let output = host
            .output(fill, Box::new(|e| panic!("output: {e}")))
            .unwrap();
        std::thread::sleep(Duration::from_secs(1));
        drop(output);
        assert!(*played.lock().unwrap() >= 48_000, "output");
        for source in host.sources() {
            let heard = Arc::new(Mutex::new((0usize, true)));
            let counted = heard.clone();
            let chunk: CaptureFn = Box::new(move |format, samples| {
                assert_eq!(format.rate, RATE);
                let mut heard = counted.lock().unwrap();
                heard.0 += samples.len() / usize::from(format.channels);
                heard.1 &= samples.iter().all(|s| s.is_finite());
            });
            let failed: FailedFn = Box::new(move |e| panic!("{source:?}: {e}"));
            let capture = host.capture(source, chunk, failed).unwrap();
            std::thread::sleep(Duration::from_secs(1));
            drop(capture);
            let (frames, finite) = *heard.lock().unwrap();
            println!("{source:?}: {frames} frames in about 1 s");
            assert!(frames >= 40_000 && finite, "{source:?}");
        }
    }
}
