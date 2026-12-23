//! Streams this device's displays: the ScreenCast portal, PipeWire and the
//! encoder behind the core's traits. `x11_host` has the X11 part.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, ResponseError, Session};
use futures_util::StreamExt;
use tokio::sync::oneshot;
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{
    Capture, Captured, CodecCaps, DisplayHost, DisplayMode, DisplayTarget, EncodeRequest, Encoded,
    Encoder, Pipeline, SourceFrame, StreamConfig, VideoSource, VirtualDisplay,
    VirtualDisplayDriver,
};
use wsf_core::{Error, Result};

use super::extra_output::{ExtraOutput, Maker, OutputCapture};
use super::nvenc::{self, NvEncoder};
use super::pipewire::{self, Picture, Slot, SlotCapture, Stream, Target};
use super::vaapi::{self, VaEncoder};
use super::x11_host::{self, X11Host};
use super::{PORTAL_CHECK, ask_portal, bus, no_session, runtime, session, session_regions};
use crate::Permission;
use crate::displays::{Displays, Held};
use crate::linux_state::{
    EncoderKind, Place, SessionKind, cast_mode, pick_encoder, read_token, write_token,
};
use crate::spa::Format;

/// For the user to answer the dialog.
const ANSWER: Duration = Duration::from_secs(120);
/// After a refusal no dialog appears for so long, although the viewer asks
/// again and again.
const REFUSED: Duration = Duration::from_secs(60);
/// For the remote desktop session to see a new monitor.
const APPEARS: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(50);
/// How long a screen is captured for a stream that does not come.
const UNUSED: Duration = Duration::from_secs(10);
/// Above that of every monitor.
const ANY_RATE: u32 = 500_000;

/// Streams this device's displays. `home` keeps what lets it ask only once.
pub fn display_host(home: &Path) -> Result<Box<dyn DisplayHost>> {
    match session() {
        Some(SessionKind::Wayland) => {}
        Some(SessionKind::X11) => {
            x11_host::available()?;
            return Ok(Box::new(X11Host));
        }
        None => return Err(no_session()),
    }
    let sources = pipewire::available().map(|()| sources());
    let virtuals = matches!(&sources, Ok(Some(s)) if s.contains(SourceType::VIRTUAL));
    let maker = if virtuals { None } else { Maker::find(home) };
    if maker.is_none() && sources?.is_none() {
        return Err(Error::Unsupported(
            "this desktop has no ScreenCast portal, or it does not answer".into(),
        ));
    }
    let portal = Arc::new(Portal {
        home: home.to_path_buf(),
        refused: Mutex::default(),
    });
    Ok(Box::new(LinuxHost {
        can_extend: virtuals || maker.is_some(),
        displays: Displays::new(Driver(portal.clone(), maker.clone()))?,
        maker,
        portal,
        waiting: Arc::default(),
    }))
}

fn sources() -> Option<SourceType> {
    ask_portal(async || {
        let proxy = Screencast::with_connection(bus().await?).await?;
        proxy.available_source_types().await
    })
}

/// What streaming needs and whether it is there.
pub fn permissions() -> Vec<Permission> {
    let needed_for = "peers viewing the screens of this device or extending its desktop";
    let permission = |name, granted| Permission {
        name,
        granted,
        needed_for,
    };
    let (name, pictures) = match session() {
        Some(SessionKind::Wayland) => (
            "the xdg-desktop-portal ScreenCast portal and the PipeWire library",
            pipewire::available().is_ok() && sources().is_some(),
        ),
        Some(SessionKind::X11) => (
            "an X server with the DAMAGE and XFIXES extensions and 8 bits per colour",
            x11_host::available().is_ok(),
        ),
        None => return Vec::new(),
    };
    let mut permissions = vec![permission(name, pictures)];
    // Without pictures nothing is streamed, and looking for encoders would
    // only start the GPU.
    if pictures {
        permissions.push(permission(
            "a video encoder: NVENC (NVIDIA's proprietary driver, libnvidia-encode) or VA-API (a driver for an AMD or Intel GPU, and the `render` group)",
            !encoders().is_empty(),
        ));
    }
    permissions
}

/// NVENC's codecs first: the host prefers it.
pub fn encoders() -> Vec<CodecCaps> {
    [nvenc::encoders(), vaapi::encoders()].concat()
}

/// Encodes with NVENC or with VA-API.
pub enum LinuxEncoder {
    Nvenc(NvEncoder),
    VaApi(VaEncoder),
}

impl LinuxEncoder {
    pub fn new(config: &StreamConfig) -> Result<LinuxEncoder> {
        match pick_encoder(config, &nvenc::encoders(), &vaapi::encoders()) {
            Some(EncoderKind::Nvenc) => NvEncoder::new(config).map(LinuxEncoder::Nvenc),
            Some(EncoderKind::VaApi) => VaEncoder::new(config).map(LinuxEncoder::VaApi),
            None => Err(Error::Unsupported(format!(
                "encoding {:?} {:?} at {}x{}",
                config.codec, config.chroma, config.mode.width, config.mode.height
            ))),
        }
    }
}

impl Encoder for LinuxEncoder {
    type Frame = Arc<Picture>;

    fn encode(
        &mut self,
        picture: &Arc<Picture>,
        request: &EncodeRequest,
    ) -> Result<Option<Encoded>> {
        match self {
            LinuxEncoder::Nvenc(encoder) => encoder.encode(picture, request),
            LinuxEncoder::VaApi(encoder) => encoder.encode(picture, request),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Asks the user for screens and remembers the answers.
struct Portal {
    home: PathBuf,
    /// When the user refused which screen.
    refused: Mutex<HashMap<String, Instant>>,
}

/// A screen that the user lets us see. The portal session and a virtual monitor
/// end with it.
struct Cast {
    // The stream goes first.
    stream: Stream,
    format: Format,
    place: Place,
    _session: oneshot::Sender<()>,
}

/// What the portal answered.
struct Granted {
    socket: OwnedFd,
    target: Target,
    place: Place,
}

enum Failure {
    Refused,
    Other(Error),
}

impl From<ashpd::Error> for Failure {
    fn from(e: ashpd::Error) -> Failure {
        match e {
            ashpd::Error::Response(ResponseError::Cancelled) => Failure::Refused,
            e => Failure::Other(Error::Video(format!("ScreenCast portal: {e}"))),
        }
    }
}

impl Portal {
    /// Where the permission for `name` is kept.
    fn token_file(name: &str) -> String {
        format!("screencast-token-{name}")
    }

    /// Starts the capture of a monitor, or of a new virtual one of this `size`.
    /// Asks the user, unless a permission for `name` is stored.
    fn cast(
        &self,
        name: &str,
        kind: SourceType,
        size: Option<(u32, u32)>,
        refresh_mhz: u32,
    ) -> Result<Cast> {
        let refusal =
            || Error::Video("the screen sharing dialog was refused or not answered".into());
        let refused = lock(&self.refused).get(name).copied();
        if refused.is_some_and(|at| at.elapsed() < REFUSED) {
            return Err(refusal());
        }
        let slot = Arc::new(Slot::default());
        let (answer, answers) = mpsc::channel();
        let (session, stop) = oneshot::channel();
        let (home, file, shown) = (self.home.clone(), Portal::token_file(name), slot.clone());
        std::thread::Builder::new()
            .name("wsf-cast".into())
            .spawn(move || match runtime() {
                Ok(runtime) => runtime.block_on(cast(&home, &file, kind, &shown, answer, stop)),
                Err(e) => {
                    let _ = answer.send(Err(Failure::Other(e)));
                }
            })?;
        let ended = |_| Error::Video("the ScreenCast session ended during start".into());
        let granted = match answers.recv().map_err(ended)? {
            Ok(granted) => granted,
            Err(Failure::Refused) => {
                lock(&self.refused).insert(name.to_owned(), Instant::now());
                return Err(refusal());
            }
            Err(Failure::Other(e)) => return Err(e),
        };
        let stream = Stream::open(granted.socket, granted.target, size, refresh_mhz, slot)?;
        let format = stream.format().map_err(|e| match size {
            Some((width, height)) => Error::Video(format!(
                "no virtual display of {width}x{height}: {e} (KDE before Plasma 6.8 makes 1920x1080 only)"
            )),
            None => e,
        })?;
        tracing::debug!("screen cast of {:?}: {format:?}", granted.place);
        Ok(Cast {
            stream,
            format,
            place: granted.place,
            _session: session,
        })
    }

    /// The next request for `name` asks the user again.
    fn forget(&self, name: &str) {
        let _ = std::fs::remove_file(self.home.join(Portal::token_file(name)));
    }
}

/// The thread of a portal session: starts it, then waits until it ends or
/// `stop` is dropped.
async fn cast(
    home: &Path,
    file: &str,
    kind: SourceType,
    slot: &Slot,
    answer: mpsc::Sender<Result<Granted, Failure>>,
    stop: oneshot::Receiver<()>,
) {
    let connected = async {
        let proxy = Screencast::with_connection(bus().await?).await?;
        let session = proxy.create_session(Default::default()).await?;
        Ok::<_, ashpd::Error>((proxy, session))
    };
    let connected = tokio::time::timeout(PORTAL_CHECK, connected).await;
    let (proxy, session) = match connected.unwrap_or(Err(ashpd::Error::NoResponse)) {
        Ok(connected) => connected,
        Err(e) => {
            let _ = answer.send(Err(e.into()));
            return;
        }
    };
    let started = async {
        let closed = session.receive_closed().await?;
        let granted = start(home, file, kind, &proxy, &session).await?;
        Ok((closed, granted))
    };
    let started = tokio::time::timeout(ANSWER, started).await;
    match started.unwrap_or(Err(Failure::Refused)) {
        Ok((mut closed, granted)) => {
            let _ = answer.send(Ok(granted));
            tokio::select! {
                _ = closed.next() => slot.end("the desktop ended the screen sharing"),
                _ = stop => {}
            }
        }
        Err(e) => {
            let _ = answer.send(Err(e));
        }
    }
    // Also takes away a dialog that nobody answered.
    let _ = session.close().await;
}

async fn start(
    home: &Path,
    file: &str,
    kind: SourceType,
    proxy: &Screencast,
    session: &Session<Screencast>,
) -> Result<Granted, Failure> {
    let cursors = proxy.available_cursor_modes().await.unwrap_or_default();
    let embedded = cursors.contains(CursorMode::EMBEDDED);
    let token = read_token(home, file);
    let options = SelectSourcesOptions::default()
        .set_sources(kind)
        .set_multiple(false)
        .set_cursor_mode(embedded.then_some(CursorMode::EMBEDDED))
        .set_persist_mode(PersistMode::ExplicitlyRevoked)
        .set_restore_token(token.as_deref());
    proxy.select_sources(session, options).await?.response()?;
    if token.is_none() {
        println!("a peer asks for a display: answer the screen sharing dialog on this screen");
    }
    let selected = proxy.start(session, None, Default::default()).await?;
    let selected = selected.response()?;
    // Tokens are single use: keep the one for the next start.
    if let Some(token) = selected.restore_token()
        && let Err(e) = write_token(home, file, token)
    {
        tracing::warn!("cannot store the screen sharing permission: {e}");
    }
    let stream = selected.streams().first();
    let stream = stream.ok_or_else(|| {
        Failure::Other(Error::Video("the ScreenCast portal gave no screen".into()))
    })?;
    let socket = proxy.open_pipe_wire_remote(session, Default::default());
    Ok(Granted {
        socket: socket.await?,
        target: Target {
            node: stream.pipe_wire_node_id(),
            serial: stream.pipewire_serial(),
        },
        place: Place {
            mapping_id: stream.mapping_id().map(Into::into),
            position: stream.position(),
            size: stream.size(),
        },
    })
}

/// The compositor's own way makes the displays where it is given, else the
/// portal.
struct Driver(Arc<Portal>, Option<Maker>);

enum LinuxDisplay {
    /// Exists as long as its portal session.
    Cast {
        cast: Box<Cast>,
        screen: ScreenInfo,
    },
    Output(ExtraOutput),
}

impl VirtualDisplay for LinuxDisplay {
    fn screen(&self) -> Result<ScreenInfo> {
        match self {
            LinuxDisplay::Cast { cast, screen } => {
                cast.stream.slot.check()?;
                Ok(whereabouts(&cast.place, *screen))
            }
            LinuxDisplay::Output(output) => output.screen(),
        }
    }
}

/// Where a screen is now, if the remote desktop session knows it by name.
fn whereabouts(place: &Place, before: ScreenInfo) -> ScreenInfo {
    if place.mapping_id.is_none() {
        return before;
    }
    let by_name = Place {
        mapping_id: place.mapping_id.clone(),
        ..Place::default()
    };
    session_regions().find(&by_name).unwrap_or(before)
}

impl VirtualDisplayDriver for Driver {
    type Display = LinuxDisplay;

    fn create(&mut self, key: u64, mode: &DisplayMode) -> Result<LinuxDisplay> {
        if let Some(maker) = &self.1 {
            return maker.make(key, mode).map(LinuxDisplay::Output);
        }
        if mode.scale_milli != 1000 {
            return Err(Error::Unsupported(
                "a virtual display with a scale (set it in the display settings of this desktop)"
                    .into(),
            ));
        }
        let before = session_regions();
        let size = (mode.width, mode.height);
        let cast = self.0.cast(
            &format!("{key:016x}"),
            SourceType::VIRTUAL,
            Some(size),
            mode.refresh_mhz,
        )?;
        let start = Instant::now();
        let screen = loop {
            let now = session_regions();
            let found = now.find(&cast.place).or_else(|| now.new_since(&before));
            if let Some(screen) = found {
                break screen;
            }
            // Without a remote desktop session nobody can point at it.
            if before.screens.is_empty() || start.elapsed() >= APPEARS {
                tracing::debug!("no pointer region for the virtual display");
                break now.made_up(&cast.place, size);
            }
            std::thread::sleep(POLL);
        };
        let cast = Box::new(cast);
        Ok(LinuxDisplay::Cast { cast, screen })
    }
}

/// A screen whose mode was asked for, captured until its stream opens.
struct Waiting {
    since: Instant,
    screen: ScreenInfo,
    cast: Cast,
}

struct LinuxHost {
    displays: Displays<Driver>,
    portal: Arc<Portal>,
    can_extend: bool,
    maker: Option<Maker>,
    waiting: Arc<Mutex<Option<Waiting>>>,
}

impl Drop for LinuxHost {
    /// The compositor's outputs outlive the program, whose end may come before
    /// the thread that removes unused displays.
    fn drop(&mut self) {
        if let Some(maker) = &self.maker {
            maker.clean();
        }
    }
}

impl LinuxHost {
    fn cast_screen(&self, screen: &ScreenInfo) -> Result<Cast> {
        let ScreenInfo {
            x,
            y,
            width,
            height,
            ..
        } = screen;
        let name = format!("{width}x{height}+{x}+{y}");
        let cast = self
            .portal
            .cast(&name, SourceType::MONITOR, None, ANY_RATE)?;
        let regions = session_regions();
        let same = match regions.find(&cast.place) {
            Some(found) => found.same_place(screen),
            // Nothing says where it is.
            None => cast.place.position.is_none() || cast.place.size.is_none(),
        };
        if !same {
            self.portal.forget(&name);
            return Err(Error::Video(format!(
                "another screen was picked in the dialog; pick the one of {width}x{height} at {x},{y}"
            )));
        }
        Ok(cast)
    }
}

impl DisplayHost for LinuxHost {
    fn encoders(&self) -> Vec<CodecCaps> {
        encoders()
    }

    fn can_extend(&self) -> bool {
        self.can_extend
    }

    /// Only the capture knows it, so this starts it, for `open` to use.
    fn mode(&self, screen: &ScreenInfo) -> Result<DisplayMode> {
        if encoders().is_empty() {
            return Err(Error::Unsupported("no video encoder".into()));
        }
        *lock(&self.waiting) = None;
        let cast = self.cast_screen(screen)?;
        let format = cast.format;
        let size = (format.width, format.height);
        *lock(&self.waiting) = Some(Waiting {
            since: Instant::now(),
            screen: *screen,
            cast,
        });
        // No common codec, for one, and the stream never opens.
        let waiting = self.waiting.clone();
        std::thread::Builder::new()
            .name("wsf-cast-end".into())
            .spawn(move || {
                std::thread::sleep(UNUSED);
                let unused = |w: &mut Waiting| w.since.elapsed() >= UNUSED;
                drop(lock(&waiting).take_if(unused));
            })?;
        // A desktop that names no rate leaves the one that was offered.
        let refresh = format.refresh_mhz.filter(|rate| *rate < ANY_RATE);
        Ok(cast_mode(screen, size, refresh))
    }

    fn open(
        &mut self,
        target: &DisplayTarget,
        config: &StreamConfig,
        key: u64,
    ) -> Result<(ScreenInfo, Box<dyn VideoSource>)> {
        let mode = &config.mode;
        let (pictures, place, screen, cast, held) = match target {
            DisplayTarget::Screen(screen) => {
                let waiting = lock(&self.waiting).take();
                let cast = match waiting.filter(|w| w.screen.same_place(screen)) {
                    Some(waiting) => waiting.cast,
                    None => self.cast_screen(screen)?,
                };
                let pictures = Pictures::of(&cast);
                (pictures, cast.place.clone(), *screen, Some(cast), None)
            }
            DisplayTarget::Camera => {
                return Err(Error::Unsupported("a camera as a display".into()));
            }
            DisplayTarget::Virtual(mode) => {
                if !mode.width.is_multiple_of(2) || !mode.height.is_multiple_of(2) {
                    return Err(Error::Unsupported("streaming an odd size".into()));
                }
                let read = |display: &LinuxDisplay| {
                    let (pictures, place) = match display {
                        LinuxDisplay::Cast { cast, .. } => (Pictures::of(cast), cast.place.clone()),
                        LinuxDisplay::Output(output) => {
                            let size = (mode.width, mode.height);
                            let capture = OutputCapture::open(&output.name, size)?;
                            (Pictures::Output(Box::new(capture)), Place::default())
                        }
                    };
                    Ok((pictures, place, display.screen()?))
                };
                let ((pictures, place, screen), held) = self.displays.acquire(key, mode, read)?;
                (pictures, place, screen, None, Some(held))
            }
        };
        let encoder = LinuxEncoder::new(config)?;
        let source = Source {
            pipeline: Pipeline::new(pictures, encoder, mode),
            place,
            screen,
            _cast: cast,
            _held: held,
        };
        Ok((screen, Box::new(source)))
    }
}

/// Where the pictures of a stream come from.
enum Pictures {
    Cast(SlotCapture),
    Output(Box<OutputCapture>),
}

impl Pictures {
    fn of(cast: &Cast) -> Pictures {
        let slot = cast.stream.slot.clone();
        Pictures::Cast(SlotCapture { slot, seen: 0 })
    }
}

impl Capture for Pictures {
    type Frame = Arc<Picture>;

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Captured<Arc<Picture>>>> {
        match self {
            Pictures::Cast(cast) => cast.next_frame(timeout),
            Pictures::Output(output) => output.next_frame(timeout),
        }
    }

    fn screen(&self) -> Option<ScreenInfo> {
        match self {
            Pictures::Cast(_) => None,
            Pictures::Output(output) => output.screen(),
        }
    }
}

struct Source {
    pipeline: Pipeline<Pictures, LinuxEncoder>,
    place: Place,
    screen: ScreenInfo,
    /// The capture of an existing screen, which ends with its stream.
    _cast: Option<Cast>,
    _held: Option<Held>,
}

impl VideoSource for Source {
    fn next(&mut self, request: &EncodeRequest) -> Result<Option<SourceFrame>> {
        self.pipeline.next(request)
    }

    fn screen(&self) -> Option<ScreenInfo> {
        let screen = self.pipeline.screen();
        screen.or_else(|| Some(whereabouts(&self.place, self.screen)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsf_core::video::Refresh;

    /// Creates a virtual display, streams 60 frames of it and removes it. The
    /// desktop asks for permission and rearranges itself.
    #[test]
    #[ignore = "adds a display to this desktop and records it; set WSF_LIVE_DISPLAY_TESTS=1"]
    fn live_virtual_display() {
        if std::env::var("WSF_LIVE_DISPLAY_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set WSF_LIVE_DISPLAY_TESTS=1 on a spare machine");
            return;
        }
        let mode = DisplayMode {
            width: 1920,
            height: 1080,
            refresh_mhz: 60_000,
            scale_milli: 1000,
        };
        let home = std::env::temp_dir().join("wsf-live-display");
        let mut host = display_host(&home).unwrap();
        assert!(host.can_extend());
        let caps = host.encoders()[0];
        println!("{caps:?}");
        let config = StreamConfig {
            codec: caps.codec,
            chroma: caps.chroma,
            mode,
            max_bitrate_kbps: 30_000,
        };
        let target = DisplayTarget::Virtual(mode);
        let (screen, mut source) = host.open(&target, &config, 1).unwrap();
        println!("{screen:?}");
        let start = Instant::now();
        let mut sizes = Vec::new();
        while sizes.len() < 60 {
            assert!(start.elapsed() < Duration::from_secs(20), "{sizes:?}");
            let frame = sizes.len() as u32;
            // Nothing moves on an empty display: only a refresh makes the
            // pipeline go on encoding.
            let request = EncodeRequest {
                frame,
                bitrate_kbps: 20_000,
                refresh: match frame {
                    n if n % 20 == 0 => Refresh::Keyframe,
                    n if n > 10 => Refresh::From(n - 1),
                    _ => Refresh::None,
                },
                acked: frame.checked_sub(1),
            };
            let Some(frame) = source.next(&request).unwrap() else {
                continue;
            };
            assert_eq!(frame.encoded.data[..3], [0, 0, 0]);
            sizes.push(frame.encoded.data.len());
        }
        println!("60 frames in {:?}, bytes {sizes:?}", start.elapsed());
    }
}
