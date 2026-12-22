//! The main window: the left rail, the pages, the banners and the pairing
//! dialog, drawn from the [`Store`] with GPUI. What it says comes from
//! [`crate::model`].

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use std::ops::Range;

use gpui::{
    AnyElement, App, Bounds, ClickEvent, ClipboardItem, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, FontWeight, Image, ImageFormat,
    KeyBinding, KeyDownEvent, ObjectFit, PathPromptOptions, Pixels, Point, Rgba, ScrollHandle,
    SharedString, Stateful, Subscription, Task, TitlebarOptions, Toggled, UTF16Selection, Window,
    WindowAppearance, WindowBounds, WindowHandle, WindowOptions, actions, canvas, div, img,
    prelude::*, px, rgb, rgba, size,
};
use gpui::{Div, Role};
use jiff::tz::TimeZone;
use wsf_core::DeviceId;
use wsf_core::audio::{AudioSource, Destination};
use wsf_core::control::{MAX_LINES, OwnershipInfo, PairingPrompt, PeerInfo, Snapshot};
use wsf_core::desktop::Area;
use wsf_core::files::queued_id;

use wsf_update::install::{self, Done, Installed, Ready};
use wsf_update::{Https, Report};

use crate::bridge::{Bridge, FromService, ServiceState, ToService};
use crate::field::NameText;
use crate::model::{
    self, ClipRow, Command, DisplayRow, FileRow, LineFilter, NameFor, SendNotice, SentFiles,
    ShowWhat, StartAtSignIn, Status,
};

/// The widest a page gets, the same for all of them: a page sets no width of its own.
const PAGE_WIDTH: f32 = 860.;
const PAGE_PADDING: f32 = 26.;
const RAIL_WIDTH: f32 = 196.;

actions!(wsf_app, [FocusNext, FocusPrev]);

/// Tab and Shift+Tab move the focus through the window.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrev, None),
    ]);
}

/// The colours of the mockups (`--w-*`), light and dark.
#[derive(Clone, Copy)]
struct Theme {
    bg: Rgba,
    side: Rgba,
    card: Rgba,
    fg: Rgba,
    muted: Rgba,
    line: Rgba,
    hover: Rgba,
    accent: Rgba,
    accent_fg: Rgba,
    accent_soft: Rgba,
    ok: Rgba,

    warn: Rgba,
    warn_soft: Rgba,
    off: Rgba,
    bad: Rgba,
    bad_soft: Rgba,
}

impl Theme {
    fn new(dark: bool) -> Theme {
        if dark {
            Theme {
                bg: rgb(0x1b1e25),
                side: rgb(0x16181e),
                card: rgb(0x22262e),
                fg: rgb(0xe7e9ee),
                muted: rgb(0x98a0ae),
                line: rgb(0x2d323c),
                hover: rgb(0x2a2f38),
                accent: rgb(0x5b8cff),
                accent_fg: rgb(0xffffff),
                accent_soft: rgb(0x233357),
                ok: rgb(0x3ecf73),

                warn: rgb(0xf0a83a),
                warn_soft: rgb(0x3a2c14),
                off: rgb(0x6b7280),
                bad: rgb(0xf26b6b),
                bad_soft: rgb(0x3d1e1e),
            }
        } else {
            Theme {
                bg: rgb(0xf7f8fa),
                side: rgb(0xeef0f4),
                card: rgb(0xffffff),
                fg: rgb(0x1b1f27),
                muted: rgb(0x687080),
                line: rgb(0xe1e4ea),
                hover: rgb(0xe7eaf0),
                accent: rgb(0x2563eb),
                accent_fg: rgb(0xffffff),
                accent_soft: rgb(0xe3ebfd),
                ok: rgb(0x16a34a),

                warn: rgb(0xb45309),
                warn_soft: rgb(0xfdf0d9),
                off: rgb(0x9aa1ad),
                bad: rgb(0xdc2626),
                bad_soft: rgb(0xfde2e2),
            }
        }
    }
}

fn is_dark(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// A message about the last action, shown under the banners: an error until
/// it is dismissed, any other one for [`model::NOTICE_TIME`].
#[derive(Clone)]
pub struct Notice {
    error: bool,
    text: String,
    since: Instant,
}

impl Notice {
    pub fn new(error: bool, text: impl Into<String>) -> Notice {
        Notice {
            error,
            text: text.into(),
            since: Instant::now(),
        }
    }

    fn expired(&self, now: Instant) -> bool {
        !self.error && now >= self.since + model::NOTICE_TIME
    }
}

/// What the app knows about the service, shared by the window and the tray.
pub struct Store {
    pub snapshot: Option<Snapshot>,
    /// When the snapshot arrived, for the pairing countdown.
    pub received: Instant,
    pub state: ServiceState,
    pub bridge: Bridge,
    pub notice: Option<Notice>,
    /// The files sent from the app or the tray, one entry for each choice of
    /// files, until their result was shown.
    sent: Vec<SentFiles>,
    /// The thumbnails of the clipboard history by its numbers; `None` until the
    /// service sent it.
    thumbnails: HashMap<u32, Option<Arc<Image>>>,
    pub window: Option<WindowHandle<MainWindow>>,
    opening: bool,
    /// Index into `cx.displays()` for the window; `None`: the primary one.
    pub display: Option<usize>,
    /// Whether opened windows take the focus.
    pub focus: bool,
    /// The app's sign-in entry, as last read from the OS.
    pub start: StartAtSignIn,
    /// Where that entry lives; `None` until checked.
    autostart: Option<wsf_platform::autostart::Entry>,
    /// The Updates card.
    pub updates: model::Updates,
    /// The macOS virtual microphone's plug-in (D56).
    pub microphone: model::MicrophonePlugIn,
    /// The node home, for installing; `None` in views drawn without one.
    home: Option<PathBuf>,
    /// The app's single-instance lock, released just before the new version starts.
    app_lock: Option<File>,
    /// The arguments this app was started with, which the new version gets too.
    app_args: Vec<std::ffi::OsString>,
    /// A verified release waiting for the service to stop.
    ready: Option<Ready>,
    /// The last context operation sent from the app or the tray.
    pub context_sent: Option<model::ContextSent>,
    /// The tray asked for the name field of the Contexts page.
    pub save_context: bool,
    /// "Find monitors" waits for the service's answer.
    pub finding_monitors: bool,
    /// Why the last "Find monitors" found nothing.
    pub monitors_error: Option<String>,
}

impl Store {
    pub fn new(bridge: Bridge, display: Option<usize>, focus: bool) -> Store {
        Store {
            snapshot: None,
            received: Instant::now(),
            state: ServiceState::Connecting,
            bridge,
            notice: None,
            sent: Vec::new(),
            thumbnails: HashMap::new(),
            window: None,
            opening: false,
            display,
            focus,
            start: StartAtSignIn::default(),
            autostart: None,
            updates: model::Updates::default(),
            microphone: model::MicrophonePlugIn::default(),
            home: None,
            app_lock: None,
            app_args: Vec::new(),
            ready: None,
            context_sent: None,
            save_context: false,
            finding_monitors: false,
            monitors_error: None,
        }
    }

    /// Runs a console line. For a context operation, keeps what the Contexts
    /// page says while it waits for devices.
    pub fn run(&mut self, command: &Command) {
        if *command == Command::FindMonitors {
            self.finding_monitors = true;
            self.monitors_error = None;
        }
        if let Some(s) = &self.snapshot
            && let Some(label) = model::context_busy_label(command, s)
        {
            self.context_sent = Some((label, s.context_report.clone()));
        }
        self.bridge.run(command);
    }

    /// Finds the app's sign-in entry in the OS, makes one of 0.2.0 or older start in the tray, and
    /// reads it (at start).
    pub fn check_start_at_sign_in(&mut self) {
        match wsf_platform::autostart::app_entry() {
            Ok(entry) => {
                let failed = entry.update().err();
                self.autostart = Some(entry);
                self.read_start_at_sign_in();
                if let Some(e) = failed {
                    self.start.error = Some(format!("Cannot make it start in the tray: {e}."));
                }
            }
            Err(e) => {
                self.start = StartAtSignIn {
                    on: None,
                    error: Some(format!("Not available here: {e}.")),
                }
            }
        }
    }

    fn read_start_at_sign_in(&mut self) {
        let Some(entry) = &self.autostart else { return };
        self.start = match entry.is_set() {
            Ok(on) => StartAtSignIn {
                on: Some(on),
                error: None,
            },
            Err(e) => StartAtSignIn {
                on: None,
                error: Some(format!("Cannot read {}: {e}.", entry.location())),
            },
        };
    }

    /// Writes or removes the sign-in entry, then reads it again.
    pub fn toggle_start_at_sign_in(&mut self) {
        let (Some(entry), Some(on)) = (&self.autostart, self.start.on) else {
            return;
        };
        let failed = entry.set(!on).err().map(|e| {
            let to = if on { "off" } else { "on" };
            format!("Cannot turn it {to}: {e}.")
        });
        self.read_start_at_sign_in();
        if failed.is_some() {
            self.start.error = failed;
        }
    }

    /// Reads which virtual microphone plug-in this app carries and which is
    /// installed (macOS, at start and after each change).
    pub fn read_microphone(&mut self) {
        use wsf_platform::mac_microphone as plugin;
        if !cfg!(target_os = "macos") {
            return;
        }
        let carried = std::env::current_exe()
            .ok()
            .and_then(|exe| plugin::bundled(&exe));
        self.microphone.bundled = carried.and_then(|bundle| plugin::version(&bundle));
        self.microphone.installed = plugin::version(&plugin::installed());
    }

    /// Installs, updates or removes the plug-in through macOS's administrator
    /// prompt, on a thread of its own: the prompt waits for the user.
    pub fn change_microphone(&mut self, change: model::Change, cx: &mut Context<Store>) {
        use wsf_platform::mac_microphone as plugin;
        if self.microphone.busy {
            return;
        }
        self.microphone.busy = true;
        self.microphone.error = None;
        in_background(
            cx,
            move || {
                let carried = std::env::current_exe()
                    .ok()
                    .and_then(|exe| plugin::bundled(&exe));
                plugin::run(change, carried.as_deref())
            },
            |s, result: Result<(), String>, _| {
                s.microphone.busy = false;
                s.microphone.error = result.err();
                s.microphone.settle_until = Some(Instant::now() + Duration::from_secs(10));
                s.read_microphone();
            },
        );
    }

    /// Keeps what installing needs: the node home and the app's lock. Reads how this copy was
    /// installed, from its marker; nothing goes online.
    pub fn updater(&mut self, home: PathBuf, app_lock: File) {
        let absolute = std::path::absolute(&home).unwrap_or_else(|_| home.clone());
        // Only macOS's `open` drops the environment; elsewhere the new app inherits WSF_HOME, and
        // the Windows setup can then start it itself.
        let from_env = cfg!(target_os = "macos")
            && std::env::var_os("WSF_HOME").is_some_and(|v| !v.is_empty());
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        self.app_args = model::relaunch_args(&args, &absolute, from_env);
        self.home = Some(home);
        self.app_lock = Some(app_lock);
        self.updates.kind = Some(
            wsf_update::running_exe()
                .map_err(|e| format!("cannot find this program: {e}"))
                .and_then(|exe| wsf_update::install_kind(&exe)),
        );
    }

    /// Check for updates: asks GitHub on a thread of its own.
    pub fn check_for_updates(&mut self, cx: &mut Context<Store>) {
        if self.updates.checking || self.updates.installing {
            return;
        }
        self.updates.checking = true;
        self.updates.error = None;
        in_background(
            cx,
            || {
                let https = Https::new()?;
                let exe = wsf_update::running_exe()
                    .map_err(|e| format!("cannot find this program: {e}"))?;
                Ok(wsf_update::report(&https, &exe, wsf_update::PUBLIC_KEY))
            },
            |s, result: Result<_, String>, _| {
                s.updates.checking = false;
                match result {
                    Ok(report) => s.updates.report = Some(report),
                    Err(why) => s.updates.error = Some(format!("The check failed: {why}.")),
                }
            },
        );
    }

    /// Install: downloads and checks the release on a thread of its own, then asks the bridge to
    /// stop the service ([`Store::stopped_for_update`] goes on).
    pub fn install_update(&mut self, cx: &mut Context<Store>) {
        let installable = self.updates.report.as_ref().and_then(Report::installable);
        let (Some((feed, kind)), Some(home)) = (installable, self.home.clone()) else {
            return;
        };
        if self.updates.checking || self.updates.installing {
            return;
        }
        let feed = feed.clone();
        self.updates.installing = true;
        self.updates.error = None;
        in_background(
            cx,
            move || {
                let https = Https::new()?;
                let this = Installed::this(kind, &home)
                    .map_err(|e| format!("cannot find this program: {e}"))?;
                install::prepare(&https, &feed, &this, wsf_update::PUBLIC_KEY)
            },
            |s, result, _| match result {
                Ok(ready) => {
                    s.ready = Some(ready);
                    s.bridge.send(ToService::StopForUpdate);
                }
                Err(why) => s.update_failed(why, false),
            },
        );
    }

    /// The bridge stopped the service, or could not: replaces the files on a thread of its own
    /// while holding the home lock. On success the new version starts and this app quits.
    pub fn stopped_for_update(&mut self, result: Result<(), String>, cx: &mut Context<Store>) {
        let (Some(ready), Some(home)) = (self.ready.take(), self.home.clone()) else {
            return;
        };
        if let Err(why) = result {
            self.update_failed(why, true);
            return;
        }
        let args = self.app_args.clone();
        in_background(
            cx,
            move || {
                // No service starts while the files change.
                let _lock = wsf_core::lock_home(&home).map_err(|e| e.to_string())?;
                install::apply(ready, true, &args)
            },
            |s, result, cx| match result {
                Ok(done) => s.finish_update(done, cx),
                Err(why) => s.update_failed(why, true),
            },
        );
    }

    /// The files are replaced: releases the app's lock, starts the new app and quits.
    fn finish_update(&mut self, done: Done, cx: &mut Context<Store>) {
        self.app_lock = None;
        if let Some((argv, dir)) = &done.relaunch
            && let Err(why) = install::start(argv, dir)
        {
            // This app stays; the service starts again from the new files.
            self.app_lock = self
                .home
                .as_deref()
                .and_then(|home| wsf_core::lock_app(home).ok().flatten());
            self.update_failed(
                format!(
                    "{} The new version did not start ({why}): start it yourself",
                    done.text
                ),
                true,
            );
            return;
        }
        if done.exit {
            cx.quit();
        }
    }

    /// An install that failed; `stopped`: the service was stopped and starts again.
    fn update_failed(&mut self, why: String, stopped: bool) {
        self.updates.installing = false;
        self.updates.error = Some(format!("The update failed: {why}."));
        if stopped {
            self.bridge.send(ToService::Reconnect);
        }
    }

    /// Takes in what the bridge sent; `Raise` and `Quit` are the caller's.
    pub fn apply(&mut self, msg: FromService) {
        match msg {
            FromService::State(state) => {
                if state != ServiceState::Connected
                    && let Some(s) = self.snapshot.as_mut()
                {
                    s.pairing.prompt = None;
                }
                // A lost connection answers no "Find monitors".
                if state != ServiceState::Connected {
                    self.finding_monitors = false;
                }
                // Another run of the service counts its copies from 1 again.
                if state != ServiceState::Connected {
                    self.thumbnails.clear();
                }
                // Nor a "file send". While it connects, lines still wait.
                if !matches!(state, ServiceState::Connected | ServiceState::Connecting) {
                    self.sent.iter_mut().for_each(SentFiles::forget_unanswered);
                }
                self.state = state;
            }
            FromService::Snapshot(snapshot) => {
                self.received = Instant::now();
                self.sent
                    .iter_mut()
                    .for_each(|sent| sent.update(&snapshot, self.received));
                self.fetch_thumbnails(&snapshot);
                self.snapshot = Some(*snapshot);
                self.sent
                    .retain(|sent| !sent.is_empty() && !sent.expired(self.received));
            }
            FromService::Line(line) => {
                if let Some(s) = self.snapshot.as_mut() {
                    if s.lines.len() >= MAX_LINES {
                        s.lines.remove(0);
                    }
                    s.lines.push(line);
                }
            }
            FromService::Prompt(prompt) => {
                if let Some(s) = self.snapshot.as_mut() {
                    s.pairing.prompt = prompt;
                }
            }
            FromService::Thumbnail { id, png } => {
                // Unless the copy went in the meantime.
                if let (Some(slot), Some(png)) = (self.thumbnails.get_mut(&id), png) {
                    *slot = Some(Arc::new(Image::from_bytes(ImageFormat::Png, png.0)));
                }
            }
            // The list goes to the page, not to a notice.
            FromService::Reply { line, result } if line == Command::FindMonitors.line() => {
                self.finding_monitors = false;
                self.monitors_error = result.err();
            }
            // What a queued file does next comes from the snapshots.
            FromService::Reply { line, result } if line.starts_with(model::FILE_SEND) => {
                let id = result.as_deref().ok().and_then(queued_id);
                let _ = self.sent.iter_mut().any(|sent| sent.answered(&line, id));
                self.sent.retain(|sent| !sent.is_empty());
                if let Err(why) = result {
                    self.notice = Some(Notice::new(true, why));
                }
            }
            FromService::Reply { result, .. } => {
                self.notice = match result {
                    Ok(text) if text.trim().is_empty() => None,
                    Ok(text) => Some(Notice::new(false, text.trim())),
                    Err(text) => Some(Notice::new(true, text)),
                };
            }
            // `Raise` and `Quit` are the caller's; `StoppedForUpdate` goes to `stopped_for_update`.
            FromService::Raise | FromService::Quit | FromService::StoppedForUpdate(_) => {}
        }
    }

    /// Asks for the thumbnails this snapshot has that are not here yet, and
    /// drops those of copies that are gone.
    fn fetch_thumbnails(&mut self, snapshot: &Snapshot) {
        let has = |id: &u32| snapshot.clips.iter().any(|c| c.id == *id && c.thumbnail);
        self.thumbnails.retain(|id, _| has(id));
        for clip in snapshot.clips.iter().filter(|c| c.thumbnail) {
            self.thumbnails.entry(clip.id).or_insert_with(|| {
                self.bridge.send(ToService::Thumbnail(clip.id));
                None
            });
        }
    }

    /// Sends each of `paths` to `peer`, one `file send` line each, and follows
    /// them to their end, together with files still on their way there.
    pub fn send_files(&mut self, peer: DeviceId, paths: &[PathBuf]) {
        let same = |sent: &SentFiles| sent.peer == peer && sent.is_running();
        let mut sent = match self.sent.iter().position(same) {
            Some(at) => self.sent.remove(at),
            None => SentFiles::new(peer),
        };
        for path in paths {
            match model::send_file_command(peer, path) {
                Ok(command) => {
                    sent.add(&command);
                    self.run(&command);
                }
                Err(why) => self.notice = Some(Notice::new(true, why)),
            }
        }
        if !sent.is_empty() {
            self.sent.push(sent);
        }
    }

    /// What the followed files say at `now` above `page`, each with its place
    /// in `sent`. The Clipboard page itself shows the ones on their way, and
    /// without the service nobody knows about those.
    fn send_notices(&self, page: Page, now: Instant) -> Vec<(usize, SendNotice)> {
        let Some(s) = &self.snapshot else {
            return Vec::new();
        };
        let quiet = page == Page::Clipboard || self.live().is_none();
        (self.sent.iter().enumerate())
            .filter(|(_, sent)| !sent.expired(now))
            .filter_map(|(i, sent)| Some((i, sent.notice(s, std::env::consts::OS)?)))
            .filter(|(_, notice)| !(notice.running && quiet))
            .collect()
    }

    /// A message on screen at `now` goes away by itself.
    fn message_fades(&self, now: Instant) -> bool {
        let notice = self.notice.as_ref();
        notice.is_some_and(|n| !n.error && !n.expired(now))
            || self.sent.iter().any(|sent| sent.fades(now))
    }

    /// The snapshot while the service is connected.
    pub fn live(&self) -> Option<&Snapshot> {
        self.snapshot
            .as_ref()
            .filter(|_| self.state == ServiceState::Connected)
    }

    fn prompt(&self) -> Option<&PairingPrompt> {
        self.live()?.pairing.prompt.as_ref()
    }

    /// Seconds left of the pairing window, counted down since the snapshot.
    fn window_secs_left(&self) -> Option<u64> {
        let s = self.live()?;
        let left = s
            .pairing
            .window_secs_left
            .saturating_sub(self.received.elapsed().as_secs());
        (s.pairing.window_open && left > 0).then_some(left)
    }
}

/// Opens the main window, or brings the open one forward.
pub fn open_main_window(store: &Entity<Store>, cx: &mut App) {
    let (existing, opening, index, focus) = {
        let s = store.read(cx);
        (s.window, s.opening, s.display, s.focus)
    };
    if let Some(handle) = existing {
        let shown = handle.update(cx, |_, window, _| {
            if focus {
                window.activate_window();
            }
        });
        if shown.is_ok() {
            return;
        }
    }
    if opening {
        return;
    }
    let displays = cx.displays();
    let display = match index {
        Some(i) => displays.get(i).map(|d| d.id()),
        None => cx.primary_display().map(|d| d.id()),
    };
    let bounds = Bounds::centered(display, size(px(1100.), px(720.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Workstation Fabric".into()),
            ..Default::default()
        }),
        focus,
        show: true,
        display_id: display,
        window_min_size: Some(size(px(900.), px(600.))),
        // The installers' desktop entry is `wsf-app.desktop`; docks match windows to it by name.
        app_id: Some("wsf-app".into()),
        ..Default::default()
    };
    store.update(cx, |s, _| s.opening = true);
    let view_store = store.clone();
    let opened = cx.open_window(options, move |window, cx| {
        cx.new(|cx| MainWindow::new(view_store, window, cx))
    });
    let store = store.clone();
    cx.spawn(async move |cx| {
        let handle = opened.await.ok();
        cx.update(|cx| {
            store.update(cx, |s, _| {
                s.opening = false;
                s.window = handle;
            });
        });
    })
    .detach();
}

/// Asks for files with the OS chooser (files only, several allowed) and sends
/// them to `peer`. Works with the window closed (the tray).
pub fn send_files(store: &Entity<Store>, peer: DeviceId, cx: &mut App) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some("Send".into()),
    });
    let store = store.clone();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = chosen.await else {
            return;
        };
        cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.send_files(peer, &paths);
                cx.notify();
            });
        });
    })
    .detach();
}

/// The pages of the left rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Devices,
    Clipboard,
    Arrangement,
    Displays,
    Sound,
    KeyMaps,
    Contexts,
    Diagnostics,
    Settings,
}

impl Page {
    pub const ALL: [Page; 9] = [
        Page::Devices,
        Page::Clipboard,
        Page::Arrangement,
        Page::Displays,
        Page::Sound,
        Page::KeyMaps,
        Page::Contexts,
        Page::Diagnostics,
        Page::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Page::Devices => "Devices",
            Page::Clipboard => "Clipboard",
            Page::Arrangement => "Arrangement",
            Page::Displays => "Displays",
            Page::Sound => "Sound",
            Page::KeyMaps => "Key maps",
            Page::Contexts => "Contexts",
            Page::Diagnostics => "Diagnostics",
            Page::Settings => "Settings",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Page::Devices => "devices",
            Page::Clipboard => "clipboard",
            Page::Arrangement => "arrangement",
            Page::Displays => "displays",
            Page::Sound => "sound",
            Page::KeyMaps => "keymaps",
            Page::Contexts => "contexts",
            Page::Diagnostics => "diagnostics",
            Page::Settings => "settings",
        }
    }
}

/// The open "Show a display…" chooser of the Displays page.
#[derive(Clone, Copy)]
struct Chooser {
    peer: Option<DeviceId>,
    monitor: usize,
    what: ShowWhat,
}

pub struct MainWindow {
    store: Entity<Store>,
    page: Page,
    /// The device of the Devices and Key maps pages.
    selected: Option<DeviceId>,
    confirm_unpair: bool,
    /// The key card asks whether to make a new identity.
    confirm_new_identity: bool,
    chooser: Option<Chooser>,
    events: LineFilter,
    /// Whether the bridge was asked to poll for display counters.
    polling: bool,
    bridge: Bridge,
    focus: FocusHandle,
    dialog_focus: FocusHandle,
    /// Where the page is scrolled to; the pages share one scrolling element.
    scroll: ScrollHandle,
    /// A theme forced for renders; `None`: the system's appearance.
    theme_override: Option<bool>,
    shown_prompt: Option<u64>,
    tick: Option<Task<()>>,
    /// The open name field of the Contexts page.
    name: Option<NameEdit>,
    name_focus: FocusHandle,
    /// The field just opened: the next render focuses it.
    focus_name: bool,
    /// The context whose Delete asks for confirmation, by ID.
    confirm_delete: Option<String>,
    /// The context card shown open: `None`, the active one; `Some(None)`,
    /// none.
    open_card: Option<Option<String>>,
    /// An open chooser of a context's card, with the context's ID.
    action_chooser: Option<(String, ActionChooser)>,
    /// What the Clipboard page lists: `Some(true)`, the files. `None` until it
    /// was chosen: the files if nothing was copied yet.
    list_files: Option<bool>,
    _subscriptions: Vec<Subscription>,
}

/// The name field of the Contexts page while it is open.
struct NameEdit {
    name_for: NameFor,
    text: NameText,
    /// Why the typed name was refused.
    error: Option<&'static str>,
}

/// "Place an app's windows…" or "Switch a monitor's input…" while open.
#[derive(Clone)]
enum ActionChooser {
    Place {
        program: Option<PathBuf>,
        /// Counted from 1.
        screen: usize,
        area: Area,
    },
    Input {
        /// The monitor's key.
        monitor: Option<String>,
        input: Option<u16>,
    },
}

impl Drop for MainWindow {
    /// A closed window stops the polling it asked for.
    fn drop(&mut self) {
        if self.polling {
            self.bridge.send(ToService::Poll(false));
        }
    }
}

impl MainWindow {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<MainWindow>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let subscriptions = vec![
            // `render` reads the appearance; a change only needs a redraw.
            cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
            cx.observe_in(&store, window, |this, _, window, cx| {
                this.store_changed(window, cx);
                cx.notify();
            }),
        ];
        let bridge = store.read(cx).bridge.clone();
        let mut view = MainWindow {
            store,
            page: Page::Devices,
            selected: None,
            confirm_unpair: false,
            confirm_new_identity: false,
            chooser: None,
            events: LineFilter::All,
            polling: false,
            bridge,
            focus,
            dialog_focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            theme_override: None,
            shown_prompt: None,
            tick: None,
            name: None,
            name_focus: cx.focus_handle().tab_stop(true),
            focus_name: false,
            confirm_delete: None,
            open_card: None,
            action_chooser: None,
            list_files: None,
            _subscriptions: subscriptions,
        };
        view.store_changed(window, cx);
        view
    }

    /// For renders: shows a page in a theme.
    pub fn show(&mut self, page: Page, dark: bool) {
        self.page = page;
        self.theme_override = Some(dark);
    }

    /// For renders: what the Clipboard page lists.
    pub fn list_files(&mut self, files: bool) {
        self.list_files = Some(files);
    }

    /// For renders: opens the card of the context with this ID.
    pub fn open_card(&mut self, context: &str) {
        self.open_card = Some(Some(context.to_string()));
    }

    /// For renders: opens "Switch a monitor's input…" of a context with a
    /// monitor and an input chosen.
    pub fn choose_input(&mut self, context: &str, monitor: &str, input: u16) {
        let chooser = ActionChooser::Input {
            monitor: Some(monitor.to_string()),
            input: Some(input),
        };
        self.action_chooser = Some((context.to_string(), chooser));
    }

    /// For renders: opens the Arguments field of "Open an app…" for
    /// `program` with `text` typed in it, focused.
    pub fn type_arguments(&mut self, context: &str, program: &str, text: &str) {
        let name_for = NameFor::Launch {
            id: context.to_string(),
            program: program.to_string(),
        };
        let (_, _, limit) = name_for.field();
        self.name = Some(NameEdit {
            name_for,
            text: NameText::with_limit(text, limit),
            error: None,
        });
        self.focus_name = true;
    }

    /// Moves the focus into a new pairing dialog, and back when it closes.
    fn store_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.store.read(cx).prompt().map(|p| p.id);
        if prompt != self.shown_prompt {
            match prompt {
                Some(_) => window.focus(&self.dialog_focus, cx),
                None => window.focus(&self.focus, cx),
            }
            self.shown_prompt = prompt;
        }
        // The tray's "Save current setup…".
        if self.store.read(cx).save_context {
            self.store.update(cx, |s, _| s.save_context = false);
            self.go(Page::Contexts, cx);
            self.open_name(NameFor::Save, "", cx);
        }
    }

    /// Opens a page at its top.
    fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.scroll.set_offset(Point::default());
        self.confirm_unpair = false;
        self.confirm_delete = None;
        self.name = None;
        self.action_chooser = None;
        cx.notify();
    }

    /// Opens the one-line field with `text` in it; the next render focuses
    /// it.
    fn open_name(&mut self, name_for: NameFor, text: &str, cx: &mut Context<Self>) {
        let (_, _, limit) = name_for.field();
        self.name = Some(NameEdit {
            name_for,
            text: NameText::with_limit(text, limit),
            error: None,
        });
        self.confirm_delete = None;
        self.action_chooser = None;
        self.focus_name = true;
        cx.notify();
    }

    fn close_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.name = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Sends the save or rename, or says why the name is refused.
    fn submit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let can_send = self.store.read(cx).live().is_some_and(|s| !s.context_busy);
        let Some(edit) = self.name.as_mut().filter(|_| can_send) else {
            return;
        };
        match model::name_command(&edit.name_for, &edit.text.text) {
            Ok(command) => {
                self.send(command, cx);
                self.close_name(window, cx);
            }
            Err(why) => {
                edit.error = Some(why);
                cx.notify();
            }
        }
    }

    /// Changes the name field's text; the platform's input methods learn of it.
    fn edit_name(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut NameText),
    ) {
        if let Some(name) = self.name.as_mut() {
            edit(&mut name.text);
            name.error = None;
            window.notify_text_input_changed(&self.name_focus);
            cx.notify();
        }
    }

    /// Runs a console line through the store, which keeps what a context
    /// operation says while it waits.
    fn send(&mut self, command: Command, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.run(&command);
            cx.notify();
        });
    }

    /// Sends a line built from what the user chose, or says why it cannot be
    /// one.
    fn send_or_refuse(&mut self, command: Result<Command, &'static str>, cx: &mut Context<Self>) {
        match command {
            Ok(command) => self.send(command, cx),
            Err(why) => self.store.update(cx, |s, cx| {
                s.notice = Some(Notice::new(true, why));
                cx.notify();
            }),
        }
    }

    /// Whether a context's card is open: the one opened, else the active one.
    fn card_open(&self, card: &model::ContextCard) -> bool {
        match &self.open_card {
            None => card.active,
            Some(open) => open.as_deref() == Some(card.id.as_str()),
        }
    }

    /// Asks for a program with the OS's file chooser (through the portal on
    /// Linux), then `then` with the chosen path. On macOS an app is a folder.
    fn choose_program(
        &mut self,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + 'static,
    ) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: cfg!(target_os = "macos"),
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                then(this, path, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// "Change…" of the receiving folder: asks for a folder with the OS
    /// chooser.
    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(folder) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.send_or_refuse(model::folder_command(&folder), cx);
            });
        })
        .detach();
    }

    fn edit_action_chooser(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut ActionChooser),
    ) {
        if let Some((_, chooser)) = self.action_chooser.as_mut() {
            edit(chooser);
        }
        cx.notify();
    }

    /// Keeps one 1 s timer while something on screen changes with time alone:
    /// a pairing countdown, a message that goes away, the speed of a file.
    fn tick_if_needed(&mut self, cx: &mut Context<Self>) {
        if self.tick.is_some() || !self.needs_tick(cx) {
            return;
        }
        self.tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep = this.update(cx, |this, cx| {
                    cx.notify();
                    let keep = this.needs_tick(cx);
                    if !keep {
                        this.tick = None;
                    }
                    keep
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn needs_tick(&self, cx: &App) -> bool {
        let store = self.store.read(cx);
        let page = match self.page {
            Page::Devices => store.window_secs_left().is_some(),
            Page::Clipboard => store.live().is_some_and(model::files_running),
            _ => false,
        };
        page || store.message_fades(Instant::now())
    }

    /// Asks the bridge for a snapshot every second while the Displays or the
    /// Sound page shows counters of a running stream, or for a while after a
    /// change of the virtual microphone's plug-in, and stops it otherwise.
    fn poll_if_needed(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let live = store.live();
        let settling = model::microphone_settling(&store.microphone, Instant::now());
        let wanted = match self.page {
            Page::Displays => live.is_some_and(model::displays_running),
            Page::Sound => live.is_some_and(|s| model::sound_running(s) || settling),
            _ => false,
        };
        if wanted != self.polling {
            self.bridge.send(ToService::Poll(wanted));
            self.polling = wanted;
        }
    }

    /// The selected device, or the first paired one if it is gone.
    fn select_valid(&mut self, s: &Snapshot) -> Option<DeviceId> {
        if self
            .selected
            .is_none_or(|id| !s.peers.iter().any(|p| p.peer.id == id))
        {
            self.selected = model::paired_in_order(s).first().map(|p| p.peer.id);
            self.confirm_unpair = false;
        }
        self.selected
    }

    /// Opens the chooser for `peer` if it is online, else the first online
    /// device.
    fn open_chooser(&mut self, peer: Option<DeviceId>, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let devices = store.snapshot.as_ref().map(model::chooser_devices);
        let online = |id: &DeviceId| {
            devices
                .as_ref()
                .is_some_and(|d| d.iter().any(|p| p.peer.id == *id))
        };
        let first = devices.as_ref().and_then(|d| d.first()).map(|p| p.peer.id);
        self.chooser = Some(Chooser {
            peer: peer.filter(online).or(first),
            monitor: 1,
            what: ShowWhat::DEFAULT,
        });
        cx.notify();
    }

    fn edit_chooser(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Chooser)) {
        if let Some(chooser) = self.chooser.as_mut() {
            edit(chooser);
        }
        cx.notify();
    }

    fn waiting(&self, ui: &Ui, page: Page) -> gpui::AnyElement {
        div()
            .child(ui.heading("page-title", page.title(), 1))
            .child(
                ui.text("no-data", "Waiting for the background service.")
                    .text_color(ui.t.muted),
            )
            .into_any_element()
    }
}

/// Everything the builders need from the view.
struct Ui {
    t: Theme,
    /// A dialog is open: controls behind it leave the tab order.
    modal: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Primary,
    Normal,
    Danger,
}

fn eid(text: impl Into<SharedString>) -> ElementId {
    ElementId::Name(text.into())
}

impl Ui {
    fn button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        kind: Kind,
    ) -> Stateful<Div> {
        let label = label.into();
        let t = self.t;
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .focusable()
            .tab_stop(!self.modal)
            .flex()
            .flex_none()
            .items_center()
            .px(px(13.))
            .py(px(6.))
            .rounded(px(6.))
            .border_1()
            .cursor_pointer()
            .whitespace_nowrap()
            .map(|d| match kind {
                Kind::Primary => d
                    .bg(t.accent)
                    .border_color(t.accent)
                    .text_color(t.accent_fg),
                Kind::Normal => d
                    .bg(t.card)
                    .border_color(t.line)
                    .text_color(t.fg)
                    .hover(|s| s.bg(t.hover)),
                Kind::Danger => d
                    .bg(t.card)
                    .border_color(t.line)
                    .text_color(t.bad)
                    .hover(|s| s.bg(t.bad_soft)),
            })
            .focus_visible(|s| s.border_color(t.fg))
            .child(label)
    }

    /// A switch; the caller adds the click unless it is locked.
    fn switch(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        on: bool,
        locked: bool,
    ) -> Stateful<Div> {
        let t = self.t;
        div()
            .id(id)
            .role(Role::Switch)
            .aria_label(label)
            .aria_description(detail)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .focusable()
            .tab_stop(!self.modal)
            .flex_none()
            .w(px(38.))
            .h(px(20.))
            .rounded_full()
            .border_1()
            .map(|d| {
                if on {
                    d.bg(t.accent).border_color(t.accent)
                } else {
                    d.border_color(t.muted)
                }
            })
            .when(locked, |d| d.opacity(0.55))
            .when(!locked, |d| d.cursor_pointer())
            .focus_visible(|s| s.border_color(t.fg))
            .child(
                div()
                    .size(px(12.))
                    .mt(px(3.))
                    .ml(if on { px(21.) } else { px(4.) })
                    .rounded_full()
                    .bg(if on { rgb(0xffffff) } else { t.muted }),
            )
    }

    fn heading(
        &self,
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        level: usize,
    ) -> Stateful<Div> {
        let text = text.into();
        let size = match level {
            1 => px(20.),
            2 => px(17.),
            _ => px(15.),
        };
        div()
            .id(id)
            .role(Role::Heading)
            .aria_level(level)
            .aria_label(text.clone())
            .text_size(size)
            .font_weight(FontWeight::SEMIBOLD)
            .child(text)
    }

    /// The small capitals above a card, as a level 3 heading.
    fn label(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        let text: SharedString = text.into();
        div()
            .id(id)
            .role(Role::Heading)
            .aria_level(3)
            .aria_label(text.clone())
            .mt(px(18.))
            .mb(px(8.))
            .text_size(px(11.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(self.t.muted)
            .child(SharedString::from(text.to_uppercase()))
    }

    /// Text that screen readers read.
    fn text(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        let text = text.into();
        div()
            .id(id)
            .role(Role::Label)
            .aria_label(text.clone())
            .child(text)
    }

    fn muted(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        self.text(id, text)
            .text_size(px(12.))
            .text_color(self.t.muted)
    }

    fn card(&self) -> Div {
        div()
            .bg(self.t.card)
            .border_1()
            .border_color(self.t.line)
            .rounded(px(8.))
    }

    fn chip(&self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        self.text(id, text)
            .flex_none()
            .px(px(9.))
            .py(px(2.))
            .rounded_full()
            .text_size(px(12.))
            .bg(self.t.accent_soft)
            .text_color(self.t.accent)
    }

    /// The frame of a segmented control, a radio group.
    fn segments(&self, id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
        div()
            .id(id)
            .role(Role::RadioGroup)
            .aria_label(label)
            .flex()
            .flex_none()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(7.))
            .bg(self.t.side)
            .border_1()
            .border_color(self.t.line)
    }

    /// One choice of a segmented control; the caller adds the click.
    fn segment(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on: bool,
    ) -> Stateful<Div> {
        let label = label.into();
        let t = self.t;
        div()
            .id(id)
            .role(Role::RadioButton)
            .aria_label(label.clone())
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .focusable()
            .tab_stop(!self.modal)
            .px(px(10.))
            .py(px(3.))
            .rounded(px(5.))
            .border_1()
            .cursor_pointer()
            .whitespace_nowrap()
            .map(|d| {
                if on {
                    d.bg(t.card)
                        .border_color(t.line)
                        .font_weight(FontWeight::SEMIBOLD)
                } else {
                    d.border_color(t.side)
                        .text_color(t.muted)
                        .hover(|s| s.text_color(t.fg))
                }
            })
            .focus_visible(|s| s.border_color(t.fg))
            .child(label)
    }

    /// A check box with a title and a detail; the caller adds the click.
    fn check(
        &self,
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        on: bool,
    ) -> Stateful<Div> {
        let (title, detail) = (title.into(), detail.into());
        let t = self.t;
        div()
            .id(id)
            .role(Role::CheckBox)
            .aria_label(title.clone())
            .aria_description(detail.clone())
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .focusable()
            .tab_stop(!self.modal)
            .flex()
            .items_start()
            .gap(px(9.))
            .p(px(12.))
            .rounded(px(8.))
            .border_1()
            .cursor_pointer()
            .map(|d| {
                if on {
                    d.bg(t.accent_soft).border_color(t.accent)
                } else {
                    d.bg(t.card).border_color(t.line).hover(|s| s.bg(t.hover))
                }
            })
            .focus_visible(|s| s.border_color(t.fg))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(16.))
                    .mt(px(1.))
                    .rounded(px(4.))
                    .border_1()
                    .text_size(px(11.))
                    .map(|d| {
                        if on {
                            d.bg(t.accent)
                                .border_color(t.accent)
                                .text_color(t.accent_fg)
                                .child("✓")
                        } else {
                            d.border_color(t.muted)
                        }
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_size(px(12.)).text_color(t.muted).child(detail)),
            )
    }

    fn status(&self, id: impl Into<ElementId>, status: Status) -> Stateful<Div> {
        let t = self.t;
        let (fg, bg) = match status {
            Status::Ok => (t.ok, t.hover),
            Status::Missing => (t.warn, t.warn_soft),
            Status::Off => (t.muted, t.side),
        };
        self.text(id, status.word())
            .flex_none()
            .w(px(64.))
            .flex()
            .justify_center()
            .py(px(2.))
            .rounded_full()
            .text_size(px(12.))
            .bg(bg)
            .text_color(fg)
    }

    /// A row of a form: a muted label left, the control right of it.
    fn field(&self, label: impl Into<SharedString>, control: impl IntoElement) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .w(px(130.))
                    .flex_none()
                    .text_color(self.t.muted)
                    .child(label.into()),
            )
            .child(control)
    }

    fn dot(&self, online: bool) -> Div {
        div().flex_none().size(px(8.)).rounded_full().bg(if online {
            self.t.ok
        } else {
            self.t.off
        })
    }

    /// A row of a settings card: title and detail left, the control right.
    fn setting(
        &self,
        first: bool,
        title: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        control: impl IntoElement,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .px(px(16.))
            .py(px(11.))
            .when(!first, |d| d.border_t_1().border_color(self.t.line))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title.into()))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(self.t.muted)
                            .child(detail.into()),
                    ),
            )
            .child(control)
    }

    fn banner(
        &self,
        id: &str,
        text: impl Into<SharedString>,
        detail: Option<String>,
        warn: bool,
    ) -> Div {
        let t = self.t;
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .px(px(14.))
            .py(px(10.))
            .mb(px(14.))
            .rounded(px(8.))
            .bg(if warn { t.warn_soft } else { t.accent_soft })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        self.text(eid(format!("{id}-text")), text)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if warn { t.warn } else { t.accent }),
                    )
                    .when_some(detail, |d, detail| {
                        d.child(self.muted(eid(format!("{id}-detail")), detail))
                    }),
            )
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_name) {
            window.focus(&self.name_focus, cx);
        }
        self.tick_if_needed(cx);
        self.poll_if_needed(cx);
        let dark = self
            .theme_override
            .unwrap_or_else(|| is_dark(window.appearance()));
        let store = self.store.read(cx);
        let ui = Ui {
            t: Theme::new(dark),
            modal: store.prompt().is_some(),
        };
        let t = ui.t;
        let prompt = store.prompt().cloned();
        let page = match self.page {
            Page::Devices => self.devices(&ui, cx).into_any_element(),
            Page::Clipboard => self.clipboard(&ui, cx),
            Page::Arrangement => self.arrangement(&ui, window, cx),
            Page::Displays => self.displays(&ui, cx),
            Page::Sound => self.sound(&ui, cx),
            Page::KeyMaps => self.keymaps(&ui, cx),
            Page::Contexts => self.contexts(&ui, window, cx),
            Page::Diagnostics => self.diagnostics(&ui, cx),
            Page::Settings => self.settings(&ui, cx).into_any_element(),
        };
        let content = div()
            .id("content")
            .flex_1()
            // Without it the column is as wide as its widest content and
            // runs past the window's right edge.
            .min_w(px(0.))
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(px(PAGE_PADDING))
            .py(px(22.))
            .child(
                div()
                    .debug_selector(|| "page".into())
                    .max_w(px(PAGE_WIDTH))
                    .children(self.banners(&ui, cx))
                    .child(page),
            );
        div()
            .id("root")
            .role(Role::Application)
            .aria_label("Workstation Fabric")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPrev, window, cx| window.focus_prev(cx)))
            .relative()
            .size_full()
            .flex()
            .bg(t.bg)
            .text_color(t.fg)
            .text_size(px(13.))
            .child(self.rail(&ui, cx))
            .child(content)
            .when_some(prompt, |d, prompt| d.child(self.dialog(&ui, &prompt, cx)))
    }
}

impl MainWindow {
    fn rail(&self, ui: &Ui, cx: &mut Context<Self>) -> impl IntoElement {
        let t = ui.t;
        let me = self.store.read(cx).snapshot.as_ref().map(|s| {
            (
                s.device.name.clone(),
                format!(
                    "{} · {}",
                    model::platform_label(&s.device.platform),
                    model::short_id(&s.device.id)
                ),
            )
        });
        let item = |page: Page, cx: &mut Context<Self>| {
            let on = self.page == page;
            div()
                .id(eid(format!("rail-{}", page.slug())))
                .role(Role::Tab)
                .aria_label(page.title())
                .aria_selected(on)
                .focusable()
                .tab_stop(!ui.modal)
                .relative()
                .flex()
                .items_center()
                .px(px(10.))
                .py(px(7.))
                .rounded(px(6.))
                .cursor_pointer()
                .border_1()
                .border_color(t.side)
                .hover(|s| s.bg(t.hover))
                .focus_visible(|s| s.border_color(t.fg))
                .when(on, |d| {
                    d.bg(t.hover).font_weight(FontWeight::SEMIBOLD).child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(8.))
                            .bottom(px(8.))
                            .w(px(3.))
                            .rounded(px(3.))
                            .bg(t.accent),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.go(page, cx)))
                .child(page.title())
        };
        let (main, settings): (Vec<Page>, Vec<Page>) =
            Page::ALL.into_iter().partition(|p| *p != Page::Settings);
        div()
            .id("rail")
            .role(Role::TabList)
            .aria_label("Pages")
            .flex_none()
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(8.))
            .py(px(10.))
            .bg(t.side)
            .border_r_1()
            .border_color(t.line)
            .children(main.into_iter().map(|p| item(p, cx)))
            .child(div().flex_1())
            .children(settings.into_iter().map(|p| item(p, cx)))
            .when_some(me, |d, (name, about)| {
                d.child(
                    div()
                        .mt(px(4.))
                        .p(px(10.))
                        .border_t_1()
                        .border_color(t.line)
                        .text_size(px(12.))
                        .text_color(t.muted)
                        .child(
                            ui.text("me-name", name)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.fg),
                        )
                        .child(ui.text("me-about", about)),
                )
            })
    }

    fn banners(&self, ui: &Ui, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let store = self.store.read(cx);
        let bridge = store.bridge.clone();
        let mut banners = Vec::new();
        let mut key_problem = None;
        match &store.state {
            ServiceState::Connected => {}
            // Built last: its buttons need the context the store borrows.
            ServiceState::KeyProblem(line) => key_problem = Some(line.clone()),
            ServiceState::Connecting => banners.push(
                ui.banner(
                    "connecting",
                    "Connecting to the background service…",
                    None,
                    false,
                )
                .into_any_element(),
            ),
            ServiceState::Stopped(reason) => banners.push(
                ui.banner(
                    "stopped",
                    "The background service stopped",
                    Some(reason.clone()),
                    true,
                )
                // Not while an update replaces the files the service runs from.
                .when(!store.updates.installing, |d| {
                    d.child(
                        ui.button("start-service", "Start", Kind::Primary)
                            .on_click({
                                let bridge = bridge.clone();
                                move |_, _, _| bridge.send(ToService::Reconnect)
                            }),
                    )
                })
                .into_any_element(),
            ),
            ServiceState::Mismatch(text) => banners.push(
                ui.banner(
                    "mismatch",
                    "The background service is another version",
                    Some(text.clone()),
                    true,
                )
                .child(
                    ui.button("restart-mismatch", "Restart the service", Kind::Primary)
                        .on_click({
                            let bridge = bridge.clone();
                            move |_, _, _| bridge.send(ToService::Restart)
                        }),
                )
                .into_any_element(),
            ),
        }
        if let Some(s) = store.live()
            && let OwnershipInfo::ControlledBy { peer } = s.ownership
        {
            let name = model::peer_name(s, &peer);
            let kind = model::device_kind(std::env::consts::OS);
            banners.push(
                ui.banner(
                    "controlled",
                    format!("{name} controls this {kind}"),
                    None,
                    false,
                )
                .child(ui.button("release", "Release", Kind::Primary).on_click({
                    let bridge = bridge.clone();
                    move |_, _, _| bridge.run(&Command::Release)
                }))
                .into_any_element(),
            );
        }
        let now = Instant::now();
        for (i, notice) in store.send_notices(self.page, now) {
            let show = notice.running.then(|| {
                ui.button(eid(format!("sent-{i}-show")), "Show", Kind::Normal)
                    .aria_description("Opens the Clipboard page")
                    .on_click(cx.listener(|this, _, _, cx| this.go(Page::Clipboard, cx)))
            });
            let dismiss = ui
                .button(eid(format!("sent-{i}-close")), "Dismiss", Kind::Normal)
                .debug_selector(|| format!("sent-{i}-close"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        if i < s.sent.len() {
                            s.sent.remove(i);
                        }
                        cx.notify();
                    });
                }));
            banners.push(
                ui.banner(
                    &format!("sent-{i}"),
                    notice.text,
                    notice.detail,
                    notice.error,
                )
                .children(show)
                .child(dismiss)
                .into_any_element(),
            );
        }
        if let Some(notice) = store.notice.clone().filter(|n| !n.expired(now)) {
            banners.push(
                ui.banner("notice", notice.text, None, notice.error)
                    .child(ui.button("notice-close", "Dismiss", Kind::Normal).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.notice = None;
                                cx.notify();
                            });
                        }),
                    ))
                    .into_any_element(),
            );
        }
        if let Some(line) = key_problem {
            banners.insert(0, self.key_card(ui, line, cx));
        }
        banners
    }

    /// The service stopped over its identity key: the last line of its log,
    /// "Try again", and "Make a new identity…", which asks in place first.
    fn key_card(&self, ui: &Ui, line: String, cx: &mut Context<Self>) -> AnyElement {
        let card = ui.banner("key", model::key_problem_title(&line), Some(line), true);
        let actions = div().flex().items_center().gap(px(10.));
        let actions = if self.confirm_new_identity {
            actions
                .child(ui.text("new-identity-question", model::NEW_IDENTITY_QUESTION))
                .child(
                    ui.button("new-identity-confirm", "Make a new identity", Kind::Danger)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_new_identity = false;
                            this.bridge.send(ToService::NewIdentity);
                            cx.notify();
                        })),
                )
                .child(
                    ui.button("new-identity-cancel", "Cancel", Kind::Normal)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_new_identity = false;
                            cx.notify();
                        })),
                )
        } else {
            let bridge = self.bridge.clone();
            actions
                .child(
                    ui.button("key-retry", "Try again", Kind::Primary)
                        .on_click(move |_, _, _| bridge.send(ToService::Reconnect)),
                )
                .child(
                    ui.button("new-identity", "Make a new identity…", Kind::Normal)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_new_identity = true;
                            cx.notify();
                        })),
                )
        };
        card.child(actions).into_any_element()
    }

    fn devices(&mut self, ui: &Ui, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return div().child(ui.heading("page-title", "Devices", 1)).child(
                ui.text("no-data", "Waiting for the background service.")
                    .text_color(ui.t.muted),
            );
        };
        let live = store.state == ServiceState::Connected;
        let secs_left = store.window_secs_left();
        let bridge = store.bridge.clone();
        let t = ui.t;
        let selected = self.select_valid(&s);
        let paired = model::paired_in_order(&s);

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(ui.heading("page-title", "Devices", 1))
            .child(match secs_left {
                Some(left) => ui
                    .chip(
                        "accepting",
                        format!("Accepting for {}", model::countdown(left)),
                    )
                    .into_any_element(),
                None => ui
                    .button("pair-window", "Pair…", Kind::Primary)
                    .when(live, |d| {
                        let bridge = bridge.clone();
                        d.on_click(move |_, _, _| bridge.run(&Command::Accept(120)))
                    })
                    .into_any_element(),
            });

        let count = paired.len();
        let paired_list = div()
            .id("paired")
            .role(Role::List)
            .aria_label("Paired devices")
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(paired.iter().enumerate().map(|(i, p)| {
                let id = p.peer.id;
                let on = selected == Some(id);
                let status = model::peer_status(p);
                div()
                    .id(eid(format!("peer-{id}")))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(format!("{}, {status}", p.peer.name)))
                    .aria_selected(on)
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(count)
                    .focusable()
                    .tab_stop(!ui.modal)
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .px(px(11.))
                    .py(px(10.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(if on { t.accent_soft } else { t.bg })
                    .cursor_pointer()
                    .when(on, |d| d.bg(t.accent_soft))
                    .when(!on, |d| d.hover(|s| s.bg(t.hover)))
                    .focus_visible(|s| s.border_color(t.fg))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(id);
                        this.confirm_unpair = false;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(p.peer.name.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(12.))
                                    .text_color(t.muted)
                                    .child(ui.dot(p.session.is_some()))
                                    .child(status),
                            ),
                    )
            }))
            .when(paired.is_empty(), |d| {
                d.child(ui.muted("no-paired", "No paired devices yet."))
            });

        let found = model::unpaired_discovered(&s);
        let found_count = found.len();
        let network_list = div()
            .id("discovered")
            .role(Role::List)
            .aria_label("Devices on this network")
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(found.iter().enumerate().map(|(i, d)| {
                let id = d.id;
                let status = model::discovered_status(d);
                div()
                    .id(eid(format!("found-{id}")))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(format!("{}, {status}", d.name)))
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(found_count)
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .px(px(11.))
                    .py(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(d.name.clone()),
                            )
                            .child(div().text_size(px(12.)).text_color(t.muted).child(status)),
                    )
                    .child(
                        ui.button(eid(format!("pair-{id}")), "Pair", Kind::Normal)
                            .aria_label(SharedString::from(format!("Pair with {}", d.name)))
                            .when(live, |b| {
                                let bridge = bridge.clone();
                                b.on_click(move |_, _, _| bridge.run(&Command::Pair(id)))
                            }),
                    )
            }))
            .when(found.is_empty(), |d| {
                let text = if s.running.discovery {
                    "No other devices found."
                } else {
                    "Finding devices is off (Settings)."
                };
                d.child(ui.muted("no-found", text))
            });

        let left = div()
            .flex_none()
            .w(px(300.))
            .flex()
            .flex_col()
            .child(header)
            .child(ui.label("paired-label", "Paired"))
            .child(paired_list)
            .child(ui.label("network-label", "On this network"))
            .child(network_list);

        let peer = selected.and_then(|id| s.peers.iter().find(|p| p.peer.id == id));
        let right = match peer {
            Some(peer) => self.details(ui, &s, peer, live, cx).into_any_element(),
            None => ui
                .card()
                .p(px(16.))
                .child(ui.text(
                    "no-selection",
                    "Choose Pair… here and on the other device, or Pair beside a device on this network.",
                ))
                .into_any_element(),
        };
        div()
            .flex()
            .items_start()
            .gap(px(18.))
            .child(left)
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(right))
    }

    fn details(
        &self,
        ui: &Ui,
        s: &Snapshot,
        peer: &PeerInfo,
        live: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = ui.t;
        let bridge = self.store.read(cx).bridge.clone();
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let p = &peer.peer;
        let id = p.id;
        let platform = peer.session.as_ref().map_or("Offline".to_string(), |s| {
            model::platform_label(&s.platform)
        });
        let controlling = s.ownership == (OwnershipInfo::Controlling { peer: id });
        let online = peer.session.is_some();
        let run = |command: Command| {
            let bridge = bridge.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, _: &mut App| bridge.run(&command)
        };

        // Without local capture an episode would start but carry no input.
        let capture = s.running.capture;
        let control = if controlling {
            ui.button("control", "Stop", Kind::Primary)
                .aria_label(SharedString::from(format!("Stop controlling {}", p.name)))
                .when(live, |b| b.on_click(run(Command::Stop)))
        } else {
            let why = if !capture {
                Some(format!("Needs Settings: {}", model::CAPTURE_SETTING))
            } else if !online {
                Some("The device is offline".to_string())
            } else {
                None
            };
            ui.button("control", "Control", Kind::Primary)
                .aria_label(SharedString::from(format!("Control {}", p.name)))
                .when_some(why, |b, why| b.opacity(0.55).aria_description(why))
                .when(live && online && capture, |b| {
                    b.on_click(run(Command::Control(id)))
                })
        };
        let blocked = model::send_file_block(s, peer);
        let store = self.store.clone();
        let send_file = ui
            .button("send-file", model::SEND_FILE, Kind::Normal)
            .aria_label(SharedString::from(format!("Send a file to {}", p.name)))
            .when_some(blocked.clone(), |b, why| {
                b.opacity(0.55).aria_description(why)
            })
            .when(live && blocked.is_none(), |b| {
                b.on_click(move |_, _, cx| send_files(&store, id, cx))
            });
        let top = ui
            .card()
            .p(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(ui.heading("device-name", p.name.clone(), 2))
                            .child(ui.muted(
                                "device-about",
                                format!("{platform} · {}", model::short_id(&id)),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .gap(px(10.))
                            .child(control)
                            .child(
                                ui.button("show-display", "Show a display…", Kind::Normal)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.go(Page::Displays, cx);
                                        this.open_chooser(Some(id), cx);
                                    })),
                            )
                            .child(send_file),
                    ),
            )
            .when(!capture && !controlling, |d| {
                d.child(
                    ui.muted(
                        "control-needs-capture",
                        format!(
                            "To control it, turn on \u{201c}{}\u{201d} in Settings.",
                            model::CAPTURE_SETTING
                        ),
                    )
                    .mt(px(10.)),
                )
            });

        let rows = model::permission_rows(s, peer, os);
        let permissions = ui.card().children(rows.iter().enumerate().map(|(i, row)| {
            let switch = ui
                .switch(
                    eid(format!("allow-{}", i)),
                    row.title.clone(),
                    row.detail.clone(),
                    row.on,
                    row.locked,
                )
                .when(live && !row.locked, |d| d.on_click(run(row.toggle(id))));
            ui.setting(i == 0, row.title.clone(), row.detail.clone(), switch)
        }));

        let (playing, locked, command) = model::sound_switch(s, peer, AudioSource::System);
        let title = "Play its sound here";
        let detail = match locked {
            false => format!("Whenever {} is connected and allows it", p.name),
            true => format!("This {kind} cannot play sound"),
        };
        let switch = ui
            .switch("play-sound", title, detail.clone(), playing, locked)
            .when(live && !locked, |d| d.on_click(run(command)));
        let here = ui.card().child(ui.setting(true, title, detail, switch));

        let session = peer.session.as_ref();
        let address = session
            .map(|s| s.addr.to_string())
            .or_else(|| p.addrs.first().map(|a| format!("{a} (last)")))
            .unwrap_or_else(|| "Unknown".into());
        let rtt = session.map_or("Offline".into(), |s| model::rtt_label(s.rtt_ms));
        let by = session.map_or("-".to_string(), |session| {
            if session.dialed_by_self {
                s.device.name.clone()
            } else {
                p.name.clone()
            }
        });
        let kv = [
            ("Address", address),
            ("Round trip", rtt),
            ("Connected by", by),
            ("Paired since", model::date_label(p.paired_at)),
        ];
        let ping = model::last_ping(&s.lines, &id).map(model::ping_summary);
        let actions = if self.confirm_unpair {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .mt(px(12.))
                .child(ui.text(
                    "unpair-question",
                    format!("Unpair {}? Pair again to undo.", p.name),
                ))
                .child(
                    ui.button("unpair-confirm", "Unpair", Kind::Danger)
                        .when(live, |b| b.on_click(run(Command::Unpair(id)))),
                )
                .child(
                    ui.button("unpair-cancel", "Cancel", Kind::Normal)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_unpair = false;
                            cx.notify();
                        })),
                )
        } else {
            div()
                .flex()
                .gap(px(10.))
                .mt(px(12.))
                .child(
                    ui.button("ping", "Ping", Kind::Normal)
                        .aria_label(SharedString::from(format!("Ping {}", p.name)))
                        .when(live && online, |b| b.on_click(run(Command::Ping(id)))),
                )
                .child(
                    ui.button("keymap", "Key map…", Kind::Normal)
                        .on_click(cx.listener(|this, _, _, cx| this.go(Page::KeyMaps, cx))),
                )
                .child(
                    ui.button("unpair", "Unpair", Kind::Danger)
                        .aria_label(SharedString::from(format!("Unpair {}", p.name)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_unpair = true;
                            cx.notify();
                        })),
                )
        };
        let connection = ui
            .card()
            .p(px(16.))
            .children(kv.into_iter().enumerate().map(|(i, (key, value))| {
                let spoken = SharedString::from(format!("{key}: {value}"));
                div()
                    .flex()
                    .py(px(3.))
                    .text_size(px(12.5))
                    .child(div().w(px(130.)).flex_none().text_color(t.muted).child(key))
                    .child(ui.text(eid(format!("kv-{i}")), value).aria_label(spoken))
            }))
            .when_some(ping, |d, ping| {
                d.child(ui.muted("ping-result", ping).mt(px(8.)))
            })
            .child(actions);

        div()
            .flex()
            .flex_col()
            .child(top)
            .child(ui.label(
                "permissions-label",
                format!("What {} may do on this {kind}", p.name),
            ))
            .child(permissions)
            .child(ui.label("here-label", format!("On this {kind}")))
            .child(here)
            .child(ui.label("connection-label", "Connection"))
            .child(connection)
    }

    /// The Clipboard page: what is on its way, then the clipboard history or the
    /// files that ended.
    fn clipboard(&self, ui: &Ui, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(s) = &store.snapshot else {
            return self.waiting(ui, Page::Clipboard);
        };
        let live = store.live().is_some();
        let bridge = &store.bridge;
        let os = std::env::consts::OS;
        let now = model::Now::read();
        let rows = model::file_rows(s, &now, os);
        let (mut running, ended): (Vec<FileRow>, Vec<FileRow>) =
            rows.into_iter().partition(|row| row.cancel.is_some());
        running.extend(model::clips_in_progress(s, &now));
        let clips = model::clip_rows(s, &now, os);
        let list_files = (self.list_files).unwrap_or(clips.is_empty() && !ended.is_empty());

        let (targets, none) = match model::send_targets(s) {
            Ok(targets) => (targets, None),
            Err(why) => (Vec::new(), Some(why)),
        };
        let send = targets.into_iter().map(|(peer, label)| {
            let store = self.store.clone();
            ui.button(eid(format!("send-file-{peer}")), label, Kind::Primary)
                .when(live, |b| {
                    b.on_click(move |_, _, cx| send_files(&store, peer, cx))
                })
        });
        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .child(
                ui.heading("page-title", Page::Clipboard.title(), 1)
                    .flex_1(),
            )
            .children(send);

        let in_progress = (!running.is_empty()).then(|| {
            div()
                .child(ui.label("running-label", "In progress"))
                .child(file_card(ui, "In progress", running, bridge, live))
        });
        let choice = |id: &'static str, label: &'static str, files: bool| {
            ui.segment(id, label, files == list_files)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.list_files = Some(files);
                    cx.notify();
                }))
        };
        let clear = match list_files {
            true if ended.is_empty() => None,
            false if clips.is_empty() => None,
            true => Some(("Clear finished", Command::ClearTransfers)),
            false => Some(("Clear", Command::ClearClips)),
        };
        let clear = clear.map(|(label, command)| {
            let bridge = bridge.clone();
            ui.button("clear-list", label, Kind::Normal)
                .when(live, |b| b.on_click(move |_, _, _| bridge.run(&command)))
        });
        let heading = div()
            .flex()
            .items_center()
            .justify_between()
            .mt(px(18.))
            .mb(px(10.))
            .child(
                ui.segments("clipboard-list", "What the list shows")
                    .child(choice("list-copied", "Copied", false))
                    .child(choice("list-files", "Files", true)),
            )
            .children(clear);
        let kind = model::device_kind(os);
        let list = match list_files {
            true if ended.is_empty() => ui.card().p(px(16.)).child(ui.text(
                "no-files",
                format!(
                    "Files sent with \u{201c}{}\u{201d}, and files another device sent to this \
                     {kind}, are listed here with what became of them.",
                    model::SEND_FILE
                ),
            )),
            true => file_card(ui, "Files", ended, bridge, live),
            false if clips.is_empty() => ui
                .card()
                .p(px(16.))
                .child(ui.text(
                    "no-clips",
                    format!(
                        "While the clipboard is shared, what is copied on this {kind} or on the \
                         other device is listed here, and can be copied again: text, images and \
                         files."
                    ),
                ))
                .child(ui.muted("sharing", model::sharing_text(s, os)).mt(px(8.)))
                .child(
                    div().flex().mt(px(12.)).child(
                        ui.button("to-devices", "Devices…", Kind::Normal)
                            .on_click(cx.listener(|this, _, _, cx| this.go(Page::Devices, cx))),
                    ),
                ),
            false => {
                let rows = clip_card(ui, clips, &store.thumbnails, bridge, live);
                div().child(rows).child(
                    ui.muted(
                        "clips-kept",
                        "Kept in memory only, until the background service stops.",
                    )
                    .mt(px(8.)),
                )
            }
        };
        div()
            .child(header)
            .children(none.map(|why| ui.muted("no-target", why).mt(px(4.))))
            .children(in_progress)
            .child(heading)
            .child(list)
            .into_any_element()
    }

    fn settings(&self, ui: &Ui, cx: &mut Context<Self>) -> impl IntoElement {
        // The app's own switch, which works without the service.
        let waiting = self.store.read(cx).snapshot.is_none();
        let start = model::start_row(&self.store.read(cx).start);
        let start_switch = ui
            .switch(
                "setting-start",
                start.title,
                start.detail.clone(),
                start.on,
                !start.usable,
            )
            .when(start.usable, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.toggle_start_at_sign_in();
                        cx.notify();
                    });
                }))
            });
        let start_setting = ui
            .setting(waiting, start.title, start.detail, start_switch)
            .into_any_element();
        let updates = self.updates(ui, cx);
        let store = self.store.read(cx);
        let title = ui.heading("page-title", "Settings", 1);
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let Some(s) = store.snapshot.clone() else {
            return div()
                .flex()
                .flex_col()
                .child(title)
                .child(
                    ui.text("no-data", "Waiting for the background service.")
                        .text_color(ui.t.muted),
                )
                .child(ui.label("this-pc-label", format!("This {kind}")))
                .child(ui.card().child(start_setting))
                .child(ui.label("updates-label", "Updates"))
                .child(updates);
        };
        let live = store.state == ServiceState::Connected;
        let bridge = store.bridge.clone();
        let t = ui.t;
        let rows = model::settings_rows(&s, os);
        let restart = rows.iter().any(|r| r.restart);
        let value = |id: &str, text: String| {
            ui.text(eid(id.to_string()), text)
                .flex_none()
                .px(px(10.))
                .py(px(5.))
                .min_w(px(110.))
                .rounded(px(6.))
                .border_1()
                .border_color(t.line)
                .bg(t.card)
        };

        let mut this_pc = vec![
            ui.setting(
                true,
                "Name",
                "What other devices show. Change with `wsf service --name <name>`",
                value("name-value", s.device.name.clone()),
            )
            .into_any_element(),
            start_setting,
        ];
        for (i, row) in rows.iter().enumerate() {
            let detail = if row.restart {
                format!("{}. Applies after a restart", row.detail)
            } else {
                row.detail.clone()
            };
            let switch = ui
                .switch(
                    eid(format!("setting-{i}")),
                    row.title.clone(),
                    detail.clone(),
                    row.on,
                    false,
                )
                .when(live, |d| {
                    let bridge = bridge.clone();
                    let command = row.toggle();
                    d.on_click(move |_, _, _| bridge.run(&command))
                });
            this_pc.push(
                ui.setting(false, row.title.clone(), detail, switch)
                    .into_any_element(),
            );
        }

        let locked = |id: &str, on: bool, title: &str, detail: &str| {
            ui.switch(
                eid(id.to_string()),
                title.to_string(),
                detail.to_string(),
                on,
                true,
            )
        };
        let hotkey = model::hotkey(os);
        let safety = ui
            .card()
            .child(ui.setting(
                true,
                "Emergency release",
                format!("Gives this {kind} its input back, without the network"),
                ui.chip("hotkey", hotkey),
            ))
            .child(ui.setting(
                false,
                "End control on the security screen and lock screen",
                "Always on",
                locked(
                    "secure-screen",
                    true,
                    "End control on the security screen and lock screen",
                    "Always on",
                ),
            ))
            .child(ui.setting(
                false,
                "Keep copied passwords private",
                "Content a password manager marks as private is never sent. Always on",
                locked(
                    "private-clipboard",
                    true,
                    "Keep copied passwords private",
                    "Content a password manager marks as private is never sent. Always on",
                ),
            ));
        let change_folder = ui
            .button("files-folder", "Change…", Kind::Normal)
            .aria_label("Change the folder received files are saved in")
            .when(live && s.files, |b| {
                b.on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx)))
            });
        let limits = ui
            .segments("files-limit", "Largest file a device may send")
            .children(
                model::limit_choices(&s)
                    .into_iter()
                    .map(|(label, on, command)| {
                        ui.segment(eid(format!("limit-{label}")), label, on)
                            .when(live && s.files, |d| d.on_click(on_run(&bridge, command)))
                    }),
            );
        let files = ui
            .card()
            .child(ui.setting(
                true,
                "Save received files in",
                model::folder_detail(&s),
                change_folder,
            ))
            .child(ui.setting(
                false,
                "Largest file a device may send",
                model::limit_detail(),
                limits,
            ));
        let network = ui
            .card()
            .child(ui.setting(
                true,
                "Port",
                "UDP (QUIC)",
                value("port-value", s.device.listen.port().to_string()),
            ))
            .child(ui.setting(
                false,
                "Address",
                "The address the service listens on",
                value("bind-value", s.device.listen.ip().to_string()),
            ));

        div()
            .flex()
            .flex_col()
            .child(title)
            .child(
                ui.muted("settings-sub", format!("For this {kind}."))
                    .mt(px(2.)),
            )
            .child(ui.label("this-pc-label", format!("This {kind}")))
            .child(ui.card().children(this_pc))
            .when(restart, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .mt(px(10.))
                        .child(
                            ui.text("restart-note", "Some changes apply after a restart.")
                                .text_color(t.warn),
                        )
                        .child(
                            ui.button("restart-service", "Restart the service", Kind::Normal)
                                .when(live, |b| {
                                    let bridge = bridge.clone();
                                    b.on_click(move |_, _, _| bridge.send(ToService::Restart))
                                }),
                        ),
                )
            })
            .child(ui.label("safety-label", "Safety"))
            .child(safety)
            .child(ui.label("files-settings-label", "Files"))
            .child(files)
            .child(ui.label("network-label", "Network"))
            .child(network)
            .child(ui.label("updates-label", "Updates"))
            .child(updates)
    }

    /// The Updates card: works without the service, goes online only on a click.
    fn updates(&self, ui: &Ui, cx: &mut Context<Self>) -> Div {
        let t = ui.t;
        let card = model::update_card(&self.store.read(cx).updates);
        let check = ui
            .button("check-updates", "Check for updates", Kind::Normal)
            .when(!card.check, |b| b.opacity(0.55))
            .when(card.check, |b| {
                b.on_click(cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.check_for_updates(cx);
                        cx.notify();
                    });
                }))
            });
        let mut body = div().flex().flex_col().gap(px(6.)).px(px(16.)).pb(px(12.));
        for (i, line) in card.lines.iter().enumerate() {
            body = body.child(ui.text(eid(format!("update-line-{i}")), line.clone()));
        }
        if !card.notes.is_empty() {
            body = body.child(
                ui.muted("update-notes", card.notes.join("\n"))
                    .whitespace_normal()
                    .pl(px(10.))
                    .border_l_2()
                    .border_color(t.line),
            );
        }
        if let Some((label, enabled)) = card.install {
            body = body
                .child(
                    ui.text("update-warning", model::INSTALL_WARNING)
                        .text_color(t.warn),
                )
                .child(
                    div().flex().child(
                        ui.button("install-update", label, Kind::Primary)
                            .when(!enabled, |b| b.opacity(0.55))
                            .when(enabled, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.install_update(cx);
                                        cx.notify();
                                    });
                                }))
                            }),
                    ),
                );
        }
        ui.card()
            .child(ui.setting(true, card.title, card.detail, check))
            .child(body)
    }

    fn dialog(&self, ui: &Ui, prompt: &PairingPrompt, cx: &mut Context<Self>) -> impl IntoElement {
        let t = ui.t;
        let texts = model::pairing_texts(prompt);
        let store = self.store.read(cx);
        let bridge = store.bridge.clone();
        let here = store
            .snapshot
            .as_ref()
            .map(|s| s.device.name.clone())
            .unwrap_or_default();
        let groups = model::code_groups(&prompt.code);
        let spoken: Vec<String> = groups
            .iter()
            .map(|g| g.iter().map(char::to_string).collect::<Vec<_>>().join(" "))
            .collect();
        let answer = |accept: bool| {
            let bridge = bridge.clone();
            let id = prompt.id;
            move |_: &gpui::ClickEvent, _: &mut Window, _: &mut App| {
                bridge.send(ToService::Answer { prompt: id, accept });
            }
        };
        // In the dialog the buttons are the only tab stops.
        let button = |id: &str, label: &'static str, kind: Kind| {
            ui.button(eid(id.to_string()), label, kind).tab_stop(true)
        };
        let accept = button("pair-accept", texts.accept, Kind::Primary).on_click(answer(true));
        let reject = button("pair-reject", texts.reject, Kind::Normal).on_click(answer(false));
        let code = div()
            .id("pair-code")
            .role(Role::Label)
            .aria_label(SharedString::from(format!("Code {}", spoken.join(", "))))
            .flex()
            .gap(px(8.))
            .my(px(18.))
            .children(groups.iter().enumerate().flat_map(|(g, digits)| {
                let gap = (g > 0).then(|| div().w(px(10.)).into_any_element());
                gap.into_iter().chain(digits.iter().map(|digit| {
                    div()
                        .w(px(52.))
                        .h(px(64.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(9.))
                        .bg(t.card)
                        .border_1()
                        .border_color(t.line)
                        .text_size(px(30.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(digit.to_string())
                        .into_any_element()
                }))
            }));
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x0a0f1a80))
            .occlude()
            .child(
                div()
                    .id("pairing-dialog")
                    .role(Role::Dialog)
                    .aria_label(SharedString::from(texts.title.clone()))
                    .track_focus(&self.dialog_focus)
                    .w(px(480.))
                    .p(px(26.))
                    .rounded(px(12.))
                    .bg(t.bg)
                    .border_1()
                    .border_color(t.line)
                    .text_color(t.fg)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(ui.text("pair-here", here).font_weight(FontWeight::SEMIBOLD))
                            .child(ui.muted(
                                "pair-peer",
                                format!(
                                    "{} · {}",
                                    prompt.name,
                                    model::platform_label(&prompt.platform)
                                ),
                            )),
                    )
                    .child(ui.heading("pair-title", texts.title, 2).mt(px(14.)))
                    .child(ui.text("pair-body", texts.body).text_color(t.muted))
                    .child(code)
                    .child(ui.muted("pair-note", texts.note).mb(px(16.)))
                    .child(div().flex().gap(px(10.)).map(|d| {
                        if prompt.initiated {
                            d.child(accept).child(reject)
                        } else {
                            d.justify_end().child(reject).child(accept)
                        }
                    })),
            )
    }
}

/// A click handler that runs a console line.
fn on_run(
    bridge: &Bridge,
    command: Command,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let bridge = bridge.clone();
    move |_, _, _| bridge.run(&command)
}

impl MainWindow {
    fn arrangement(&self, ui: &Ui, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return self.waiting(ui, Page::Arrangement);
        };
        let live = store.state == ServiceState::Connected;
        let bridge = store.bridge.clone();
        let t = ui.t;
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);

        // As wide as the page: the window less the rail and the padding, up to the limit.
        let width = (f32::from(window.viewport_size().width) - RAIL_WIDTH - 2. * PAGE_PADDING)
            .clamp(420., PAGE_WIDTH);
        let height = 240.;
        let c = model::canvas(&s, width, height);
        let canvas = div()
            .id("canvas")
            .debug_selector(|| "canvas".into())
            .role(Role::Group)
            .aria_label(SharedString::from(format!(
                "Monitors of this {kind} and the devices beside them"
            )))
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .mt(px(14.))
            .rounded(px(8.))
            .border_1()
            .border_color(t.line)
            .bg(t.side)
            .overflow_hidden()
            .children(c.monitors.iter().map(|m| {
                let r = m.rect;
                let title = if m.main {
                    format!("Monitor {} · main", m.number)
                } else {
                    format!("Monitor {}", m.number)
                };
                let shows = m.shows.is_some();
                let detail = m.shows.clone().unwrap_or_else(|| m.size.clone());
                div()
                    .id(eid(format!("monitor-{}", m.number)))
                    .role(Role::Label)
                    .aria_label(SharedString::from(format!("{title}, {detail}")))
                    .absolute()
                    .left(px(r.x))
                    .top(px(r.y))
                    .w(px(r.w))
                    .h(px(r.h))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .p(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .overflow_hidden()
                    .map(|d| {
                        if shows {
                            d.bg(t.accent)
                                .border_color(t.accent)
                                .text_color(t.accent_fg)
                        } else {
                            d.bg(t.card).border_color(t.line)
                        }
                    })
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(m.number.to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(div().when(!shows, |d| d.text_color(t.muted)).child(detail)),
                    )
            }))
            .children(c.peers.iter().map(|p| {
                let r = p.rect;
                let state = if p.online {
                    format!("placed {}", p.side)
                } else {
                    "offline".to_string()
                };
                let screen = p.screen.clone().unwrap_or_else(|| "screens unknown".into());
                div()
                    .id(eid(format!("canvas-peer-{}", p.id)))
                    .role(Role::Label)
                    .aria_label(SharedString::from(format!("{}, {screen}, {state}", p.name)))
                    .absolute()
                    .left(px(r.x))
                    .top(px(r.y))
                    .w(px(r.w))
                    .h(px(r.h))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .p(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t.accent)
                    .bg(t.accent_soft)
                    .overflow_hidden()
                    .when(!p.online, |d| d.border_dashed().opacity(0.6))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(p.name.clone()),
                            )
                            .child(div().text_size(px(11.)).text_color(t.muted).child(screen)),
                    )
                    .child(div().text_size(px(11.)).child(state))
            }));
        let canvas = if s.local_screens.is_empty() {
            ui.muted("no-monitors", format!("This {kind} reported no monitors."))
                .mt(px(14.))
                .into_any_element()
        } else {
            canvas.into_any_element()
        };

        let paired = model::paired_in_order(&s);
        let cards: Vec<Div> =
            paired
                .iter()
                .map(|peer| {
                    let id = peer.peer.id;
                    let name = peer.peer.name.clone();
                    let place = ui
                        .segments(eid(format!("place-{id}")), format!("Where {name} sits"))
                        .children(model::placement_options(peer).into_iter().enumerate().map(
                            |(i, o)| {
                                ui.segment(eid(format!("place-{id}-{i}")), o.label, o.on)
                                    .when(live && !o.on, |d| d.on_click(on_run(&bridge, o.command)))
                            },
                        ));
                    let actions = model::monitor_actions(&s, peer);
                    let why = if !s.running.display_viewer {
                        format!("None. This {kind} cannot show displays.")
                    } else {
                        "None. The device is offline.".to_string()
                    };
                    let monitors =
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap(px(8.))
                            .when(actions.is_empty(), |d| {
                                d.child(ui.muted(eid(format!("no-monitor-{id}")), why))
                            })
                            .children(actions.into_iter().enumerate().map(
                                |(i, (label, command))| {
                                    ui.button(
                                        eid(format!("monitor-action-{id}-{i}")),
                                        label,
                                        Kind::Normal,
                                    )
                                    .when(live, |b| b.on_click(on_run(&bridge, command)))
                                },
                            ));
                    ui.card()
                        .p(px(16.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(
                            ui.label(eid(format!("arrange-{id}")), name)
                                .mt(px(0.))
                                .mb(px(0.)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.))
                                .child(format!("Sits beside this {kind}"))
                                .child(place),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.))
                                .child(div().flex_none().child("Shown on a monitor here"))
                                .child(monitors),
                        )
                })
                .collect();
        let pointer = ui
            .card()
            .p(px(16.))
            .w(px(330.))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                ui.label("pointer-label", "How the pointer moves")
                    .mt(px(0.))
                    .mb(px(0.)),
            )
            .children(paired.iter().enumerate().map(|(i, p)| {
                ui.text(
                    eid(format!("pointer-{i}")),
                    model::pointer_sentence(&s, p, os),
                )
                .text_size(px(12.5))
            }))
            .when(paired.is_empty(), |d| {
                d.child(ui.muted(
                    "pointer-none",
                    format!("Nothing is paired: the pointer stays on this {kind}."),
                ))
            });

        div()
            .flex()
            .flex_col()
            .child(ui.heading("page-title", "Arrangement", 1))
            .child(
                ui.muted(
                    "arrange-sub",
                    format!(
                        "Choose where each device sits beside this {kind}'s monitors. Changes apply at once."
                    ),
                )
                .mt(px(2.)),
            )
            .child(canvas)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(14.))
                    .mt(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .when(cards.is_empty(), |d| {
                                d.child(ui.muted("no-paired", "No paired devices yet."))
                            })
                            .children(cards),
                    )
                    .child(pointer),
            )
            .into_any_element()
    }

    fn displays(&self, ui: &Ui, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return self.waiting(ui, Page::Displays);
        };
        let live = store.state == ServiceState::Connected;
        let bridge = store.bridge.clone();
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);

        let header = div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(ui.heading("page-title", "Displays", 1))
                    .child(
                        ui.muted(
                            "displays-sub",
                            format!(
                                "Shown on this {kind}, and this {kind}'s screens that peers view."
                            ),
                        )
                        .mt(px(2.)),
                    ),
            )
            .child(
                ui.button("show-display", "Show a display…", Kind::Primary)
                    .on_click(cx.listener(|this, _, _, cx| this.open_chooser(None, cx))),
            );
        let chooser = self.chooser.map(|c| self.chooser_card(ui, &s, c, live, cx));

        let shown: Vec<Div> = model::shown_here(&s)
            .into_iter()
            .enumerate()
            .map(|(i, row)| display_card(ui, &format!("shown-{i}"), row, &bridge, live))
            .collect();
        let viewed: Vec<Div> = model::viewed_by_peers(&s, os)
            .into_iter()
            .enumerate()
            .map(|(i, row)| display_card(ui, &format!("viewed-{i}"), row, &bridge, live))
            .collect();

        div()
            .flex()
            .flex_col()
            .child(header)
            .children(chooser)
            .child(ui.label("shown-label", "Shown here"))
            .when(shown.is_empty(), |d| {
                d.child(ui.card().p(px(16.)).child(ui.muted(
                    "shown-none",
                    format!("No monitor of this {kind} shows a display."),
                )))
            })
            .child(div().flex().flex_col().gap(px(10.)).children(shown))
            .child(ui.label(
                "viewed-label",
                format!("This {kind}'s screens, viewed by peers"),
            ))
            .when(viewed.is_empty(), |d| {
                d.child(
                    ui.card()
                        .p(px(16.))
                        .child(ui.muted("viewed-none", model::viewed_by_peers_none(&s, os))),
                )
            })
            .child(div().flex().flex_col().gap(px(10.)).children(viewed))
            .into_any_element()
    }

    /// The Sound page: sounds of peers played here, who hears this device,
    /// and what this device can do with sound (D51).
    fn sound(&self, ui: &Ui, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return self.waiting(ui, Page::Sound);
        };
        let live = store.state == ServiceState::Connected;
        let bridge = store.bridge.clone();
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let t = ui.t;
        let run = |command: Command| on_run(&bridge, command);

        let played: Vec<Div> = model::sound_rows(&s)
            .chunks(2)
            .enumerate()
            .map(|(n, rows)| {
                let card = ui.card();
                card.children(rows.iter().enumerate().map(|(i, row)| {
                    let key = format!("sound-{n}-{i}");
                    sound_row(ui, &key, row, i == 0, live, &run)
                }))
            })
            .collect();

        let heard: Vec<Div> = model::heard_rows(&s, os)
            .into_iter()
            .enumerate()
            .map(|(n, row)| {
                let id = row.peer;
                let switches = row.permissions.iter().enumerate().map(|(i, p)| {
                    let switch = ui
                        .switch(
                            eid(format!("heard-{n}-allow-{i}")),
                            p.title.clone(),
                            p.detail.clone(),
                            p.on,
                            p.locked,
                        )
                        .when(live && !p.locked, |d| d.on_click(run(p.toggle(id))));
                    ui.setting(i == 0, p.title.clone(), p.detail.clone(), switch)
                });
                let streams =
                    row.streams
                        .into_iter()
                        .enumerate()
                        .map(|(i, (what, state, stats))| {
                            div()
                                .px(px(16.))
                                .py(px(11.))
                                .border_t_1()
                                .border_color(t.line)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            ui.text(eid(format!("heard-{n}-stream-{i}")), what)
                                                .font_weight(FontWeight::SEMIBOLD),
                                        )
                                        .child(ui.chip(eid(format!("heard-{n}-state-{i}")), state)),
                                )
                                .children(stats.into_iter().enumerate().map(|(k, line)| {
                                    ui.muted(eid(format!("heard-{n}-stat-{i}-{k}")), line)
                                }))
                        });
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        ui.text(eid(format!("heard-{n}-name")), row.name)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(ui.card().children(switches).children(streams))
            })
            .collect();

        let abilities = model::sound_abilities(&s, os);
        // On macOS the virtual microphone's row installs, updates and removes
        // its plug-in (D56).
        let microphone =
            model::microphone_row(&self.store.read(cx).microphone, &s.virtual_microphone, os);
        let this = ui.card().children(abilities.into_iter().enumerate().map(
            |(i, (title, value))| {
                let plugin = microphone
                    .as_ref()
                    .filter(|_| title == model::VIRTUAL_MICROPHONE);
                let actions = plugin.map(|row| {
                    div().flex().gap(px(8.)).children(row.actions.iter().map(
                        |&(change, enabled)| {
                            let kind = match change {
                                model::Change::Install => Kind::Primary,
                                model::Change::Update => Kind::Normal,
                                model::Change::Remove => Kind::Danger,
                            };
                            let id = eid(format!("microphone-{}", change.label()));
                            ui.button(id, change.label(), kind)
                                .when(!enabled, |b| b.opacity(0.55))
                                .when(enabled, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        this.store.update(cx, |s, cx| {
                                            s.change_microphone(change, cx);
                                            cx.notify();
                                        });
                                    }))
                                })
                        },
                    ))
                });
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(16.))
                    .py(px(9.))
                    .when(i > 0, |d| d.border_t_1().border_color(t.line))
                    .child(
                        div()
                            .w(px(200.))
                            .flex_none()
                            .text_color(t.muted)
                            .child(title),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(ui.text(eid(format!("this-{i}")), value))
                            .when_some(plugin, |d, row| {
                                d.child(
                                    ui.muted("microphone-detail", row.detail.clone())
                                        .whitespace_normal(),
                                )
                            })
                            .when_some(actions, |d, actions| d.child(actions)),
                    )
            },
        ));

        div()
            .flex()
            .flex_col()
            .child(ui.heading("page-title", "Sound", 1))
            .child(
                ui.muted(
                    "sound-sub",
                    format!("Sounds of peers played on this {kind}, and who hears this {kind}."),
                )
                .mt(px(2.)),
            )
            .child(ui.label("played-label", "Played here"))
            .when(played.is_empty(), |d| {
                d.child(
                    ui.card()
                        .p(px(16.))
                        .child(ui.muted("played-none", "None. Nothing is paired.")),
                )
            })
            .child(div().flex().flex_col().gap(px(10.)).children(played))
            .child(ui.label("heard-label", "Heard by peers"))
            .child(div().flex().flex_col().gap(px(12.)).children(heard))
            .child(ui.label("this-label", format!("This {kind}")))
            .child(this)
            .into_any_element()
    }

    /// The Contexts page: saved setups of this device and the devices they
    /// name, the active one expanded, and the last operation's report (D61).
    fn contexts(&mut self, ui: &Ui, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return self.waiting(ui, Page::Contexts);
        };
        let live = store.state == ServiceState::Connected;
        let busy = model::context_busy(&s, store.context_sent.as_ref());
        let can_send = live && !s.context_busy;
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let t = ui.t;

        let header = div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(ui.heading("page-title", "Contexts", 1))
                    .child(
                        ui.muted(
                            "contexts-sub",
                            format!(
                                "Saved setups of this {kind} and the devices they name. \
                                 Switching applies each device's own part."
                            ),
                        )
                        .mt(px(2.)),
                    ),
            )
            .child(
                ui.button("context-save-open", model::SAVE_CONTEXT, Kind::Primary)
                    .when(!can_send, |b| b.opacity(0.55))
                    .when(can_send, |b| {
                        b.on_click(
                            cx.listener(|this, _, _, cx| this.open_name(NameFor::Save, "", cx)),
                        )
                    }),
            );
        let saving = matches!(self.name.as_ref(), Some(n) if n.name_for == NameFor::Save);
        let save_row = saving.then(|| {
            ui.card()
                .p(px(16.))
                .mt(px(14.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(self.name_row(ui, "context-save", "Save", can_send, window, cx))
                .child(ui.muted(
                    "context-save-note",
                    format!(
                        "Saves this {kind}'s setup and asks every connected device to save its own."
                    ),
                ))
        });
        let busy = busy.map(|text| ui.banner("context-busy", text, None, false).mt(px(14.)));

        let mut cards = Vec::new();
        for (n, card) in model::context_cards(&s, os).into_iter().enumerate() {
            cards.push(self.context_card(ui, n, card, &s, can_send, live, window, cx));
        }

        let report = model::context_report(&s, os).map(|(title, rows)| {
            let rows = rows.into_iter().enumerate().map(|(i, row)| {
                div()
                    .px(px(16.))
                    .py(px(10.))
                    .when(i > 0, |d| d.border_t_1().border_color(t.line))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                ui.text(eid(format!("report-{i}-who")), format!("{}:", row.who))
                                    .flex_none()
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(
                                ui.text(eid(format!("report-{i}-summary")), row.summary)
                                    .flex_1()
                                    .min_w(px(0.))
                                    .when(row.warn, |d| d.text_color(t.warn)),
                            ),
                    )
                    .children(row.failures.into_iter().enumerate().map(|(k, failure)| {
                        ui.text(eid(format!("report-{i}-failed-{k}")), failure)
                            .mt(px(3.))
                            .text_size(px(12.))
                            .text_color(t.warn)
                    }))
            });
            div()
                .flex()
                .flex_col()
                .child(ui.label("report-label", title))
                .child(ui.card().children(rows))
        });

        div()
            .flex()
            .flex_col()
            .child(header)
            .children(save_row)
            .children(busy)
            .child(ui.label("contexts-label", "Saved here"))
            .when(cards.is_empty(), |d| {
                d.child(ui.card().p(px(16.)).child(ui.muted(
                    "contexts-none",
                    format!(
                        "No contexts yet. {} saves what this {kind} shows and plays and where its devices sit.",
                        model::SAVE_CONTEXT
                    ),
                )))
            })
            .child(div().flex().flex_col().gap(px(10.)).children(cards))
            .children(report)
            .into_any_element()
    }

    /// One context: its name and state, the devices it names and its
    /// buttons; when open (the active one unless another was opened) also
    /// its items, clipboard switches, devices, actions and quiet switch.
    #[allow(clippy::too_many_arguments)]
    fn context_card(
        &self,
        ui: &Ui,
        n: usize,
        c: model::ContextCard,
        s: &Snapshot,
        can_send: bool,
        live: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = ui.t;
        let kind = model::device_kind(std::env::consts::OS);
        let key = format!("context-{n}");
        let name = c.name.clone();
        let button = |what: &str, label: &str, kind: Kind, enabled: bool| {
            ui.button(eid(format!("{key}-{what}")), label.to_string(), kind)
                .aria_label(SharedString::from(format!("{label}: {name}")))
                .when(!enabled, |b| b.opacity(0.55))
        };
        let switch_kind = if c.active {
            Kind::Normal
        } else {
            Kind::Primary
        };
        let (switch, update) = (c.switch(), c.update());
        let id = c.id.clone();
        let buttons = div()
            .flex()
            .flex_none()
            .gap(px(8.))
            .child(
                button("switch", "Switch", switch_kind, can_send).when(can_send, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| this.send(switch.clone(), cx)))
                }),
            )
            .child(
                button(
                    "update",
                    "Update from current setup",
                    Kind::Normal,
                    can_send,
                )
                .when(can_send, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| this.send(update.clone(), cx)))
                }),
            )
            .child(
                button("rename", "Rename", Kind::Normal, can_send).when(can_send, |b| {
                    let (id, name) = (id.clone(), name.clone());
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.open_name(NameFor::Rename(id.clone()), &name, cx)
                    }))
                }),
            )
            .child(
                button("delete", "Delete", Kind::Danger, can_send).when(can_send, |b| {
                    let id = id.clone();
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_delete = Some(id.clone());
                        this.name = None;
                        cx.notify();
                    }))
                }),
            );
        let state = c.state.map(|state| {
            let chip = ui.chip(eid(format!("{key}-state")), state);
            match state {
                "Active" => chip,
                _ => chip.bg(t.side).text_color(t.muted),
            }
        });
        let open = self.card_open(&c);
        let disclose = div()
            .id(eid(format!("{key}-open")))
            .role(Role::Button)
            .aria_label(SharedString::from(format!("Details of {}", c.name)))
            .aria_expanded(open)
            .focusable()
            .tab_stop(!ui.modal)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(26.))
            .rounded(px(6.))
            .border_1()
            .border_color(t.card)
            .cursor_pointer()
            .text_color(t.muted)
            .hover(|s| s.bg(t.hover))
            .focus_visible(|s| s.border_color(t.fg))
            .child(if open { "▾" } else { "▸" })
            .on_click({
                let id = c.id.clone();
                cx.listener(move |this, _, _, cx| {
                    this.open_card = Some((!open).then(|| id.clone()));
                    this.action_chooser = None;
                    cx.notify();
                })
            });
        let top = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w(px(0.))
                    .child(disclose)
                    .child(ui.heading(eid(format!("{key}-name")), c.name.clone(), 3))
                    .children(state),
            )
            .child(buttons);
        let chips = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .mt(px(8.))
            .children(c.devices.iter().enumerate().map(|(i, d)| {
                let status = if d.connected { "connected" } else { "offline" };
                let text = SharedString::from(format!("{} · {status}", d.name));
                div()
                    .id(eid(format!("{key}-device-{i}")))
                    .role(Role::Label)
                    .aria_label(text.clone())
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(9.))
                    .py(px(2.))
                    .rounded_full()
                    .border_1()
                    .border_color(t.line)
                    .text_size(px(12.))
                    .child(ui.dot(d.connected))
                    .child(text)
            }))
            .when(c.devices.is_empty(), |d| {
                d.child(ui.muted(eid(format!("{key}-alone")), "No other devices"))
            });
        let renaming = matches!(
            self.name.as_ref(),
            Some(NameEdit { name_for: NameFor::Rename(r), .. }) if *r == c.id
        );
        let rename = renaming.then(|| {
            self.name_row(
                ui,
                &format!("{key}-rename-field"),
                "Rename",
                can_send,
                window,
                cx,
            )
            .mt(px(12.))
        });
        let confirm = (self.confirm_delete.as_ref() == Some(&c.id)).then(|| {
            let delete = c.delete();
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .mt(px(12.))
                .child(ui.text(
                    eid(format!("{key}-delete-question")),
                    format!("Delete {} on every device?", c.name),
                ))
                .child(
                    ui.button(eid(format!("{key}-delete-confirm")), "Delete", Kind::Danger)
                        .when(!can_send, |b| b.opacity(0.55))
                        .when(can_send, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm_delete = None;
                                this.send(delete.clone(), cx);
                            }))
                        }),
                )
                .child(
                    ui.button(eid(format!("{key}-delete-cancel")), "Cancel", Kind::Normal)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_delete = None;
                            cx.notify();
                        })),
                )
        });

        let mut card = ui
            .card()
            .p(px(16.))
            .flex()
            .flex_col()
            .when(c.active, |d| d.border_color(t.accent))
            .child(top)
            .child(chips)
            .children(rename)
            .children(confirm);
        if !open {
            return card;
        }

        let row = |i: usize| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .py(px(6.))
                .when(i > 0, |d| d.border_t_1().border_color(t.line))
        };
        let items = div()
            .children(c.items.iter().enumerate().map(|(i, item)| {
                row(i)
                    .child(
                        ui.text(eid(format!("{key}-item-{i}")), item.text.clone())
                            .flex_1()
                            .min_w(px(0.)),
                    )
                    .when_some(item.state.clone(), |d, state| {
                        d.child(
                            ui.text(eid(format!("{key}-item-{i}-state")), state)
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(if item.running { t.ok } else { t.warn }),
                        )
                    })
            }))
            .when(c.items.is_empty(), |d| {
                d.child(ui.muted(
                    eid(format!("{key}-no-items")),
                    "Nothing: switching to it removes everything set here.",
                ))
            });
        let clipboard = div().children(c.clipboard.iter().enumerate().map(|(i, r)| {
            let switch = ui
                .switch(
                    eid(format!("{key}-clipboard-{i}")),
                    r.title.clone(),
                    r.detail.clone(),
                    r.on,
                    r.locked,
                )
                .when(live && !r.locked, |d| {
                    let command = r.command.clone();
                    d.on_click(cx.listener(move |this, _, _, cx| this.send(command.clone(), cx)))
                });
            row(i)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.))
                        .child(r.title.clone())
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.muted)
                                .child(r.detail.clone()),
                        ),
                )
                .child(switch)
        }));
        let devices = div()
            .children(c.devices.iter().enumerate().map(|(i, d)| {
                let forget = d.forget.clone();
                row(i)
                    .child(ui.text(eid(format!("{key}-member-{i}")), d.name.clone()))
                    .child(
                        ui.button(
                            eid(format!("{key}-forget-{i}")),
                            "Remove from this context",
                            Kind::Normal,
                        )
                        .aria_label(SharedString::from(format!(
                            "Remove {} from {}",
                            d.name, c.name
                        )))
                        .when(live, |b| {
                            b.on_click(
                                cx.listener(move |this, _, _, cx| this.send(forget.clone(), cx)),
                            )
                        }),
                    )
            }))
            .when(c.devices.is_empty(), |d| {
                d.child(ui.muted(eid(format!("{key}-no-members")), "No other devices."))
            });
        card = card
            .child(ui.label(eid(format!("{key}-items-label")), format!("On this {kind}")))
            .child(items)
            .child(ui.label(
                eid(format!("{key}-clipboard-label")),
                "Clipboard while active",
            ))
            .child(clipboard)
            .child(ui.label(eid(format!("{key}-devices-label")), "Devices"))
            .child(devices)
            .child(self.actions_section(ui, &key, &c, s, live, window, cx));
        card
    }

    /// "Actions on this PC" of an open card: the numbered actions with
    /// Remove, the three ways to add one (each locked with the reason where
    /// this OS cannot), the Arguments field or the open chooser, and the
    /// quiet switch.
    #[allow(clippy::too_many_arguments)]
    fn actions_section(
        &self,
        ui: &Ui,
        key: &str,
        c: &model::ContextCard,
        s: &Snapshot,
        live: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = ui.t;
        let kind = model::device_kind(std::env::consts::OS);
        let row = |i: usize| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .py(px(6.))
                .when(i > 0, |d| d.border_t_1().border_color(t.line))
        };
        let actions = div()
            .children(c.actions.iter().enumerate().map(|(i, a)| {
                let remove = a.remove.clone();
                row(i)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(ui.text(eid(format!("{key}-action-{i}")), a.text.clone()))
                            .when_some(a.cannot.clone(), |d, why| {
                                d.child(
                                    ui.text(eid(format!("{key}-action-{i}-cannot")), why)
                                        .text_size(px(12.))
                                        .text_color(t.warn),
                                )
                            }),
                    )
                    .child(
                        ui.button(
                            eid(format!("{key}-action-{i}-remove")),
                            "Remove",
                            Kind::Normal,
                        )
                        .aria_label(SharedString::from(format!(
                            "Remove action {} from {}",
                            i + 1,
                            c.name
                        )))
                        .when(live, |b| {
                            b.on_click(
                                cx.listener(move |this, _, _, cx| this.send(remove.clone(), cx)),
                            )
                        }),
                    )
            }))
            .when(c.actions.is_empty(), |d| {
                d.child(ui.muted(
                    eid(format!("{key}-no-actions")),
                    format!("None. They run after the setup, in order, on this {kind} only."),
                ))
            });

        let can = &s.desktop;
        let id = c.id.clone();
        let add = |what: &str, label: &str, why: &Option<String>| {
            let locked = why.is_some() || !live;
            ui.button(
                eid(format!("{key}-add-{what}")),
                label.to_string(),
                Kind::Normal,
            )
            .aria_label(SharedString::from(format!("{label} {}", c.name)))
            .when_some(model::reason(why), |b, why| b.aria_description(why))
            .when(locked, |b| b.opacity(0.55))
        };
        let open_app =
            add("launch", "Open an app…", &can.launch).when(can.launch.is_none() && live, |b| {
                let id = id.clone();
                b.on_click(cx.listener(move |this, _, _, cx| {
                    let id = id.clone();
                    this.choose_program(cx, move |this, path, cx| {
                        match model::launch_field(&id, &path) {
                            Ok(field) => this.open_name(field, "", cx),
                            Err(why) => this.send_or_refuse(Err(why), cx),
                        }
                    })
                }))
            });
        let first_program = c.programs.first().map(PathBuf::from);
        let place = add("place", "Place an app's windows…", &can.place).when(
            can.place.is_none() && live,
            |b| {
                let id = id.clone();
                b.on_click(cx.listener(move |this, _, _, cx| {
                    let chooser = ActionChooser::Place {
                        program: first_program.clone(),
                        screen: 1,
                        area: Area::Full,
                    };
                    this.action_chooser = Some((id.clone(), chooser));
                    cx.notify();
                }))
            },
        );
        let first_monitor = s.monitors.first().map(|m| m.key.clone());
        let input = add("input", "Switch a monitor's input…", &can.monitors).when(
            can.monitors.is_none() && live,
            |b| {
                let id = id.clone();
                b.on_click(cx.listener(move |this, _, _, cx| {
                    let chooser = ActionChooser::Input {
                        monitor: first_monitor.clone(),
                        input: None,
                    };
                    this.action_chooser = Some((id.clone(), chooser));
                    cx.notify();
                }))
            },
        );
        let reasons = [
            ("Open an app", &can.launch),
            ("Place an app's windows", &can.place),
            ("Switch a monitor's input", &can.monitors),
        ];
        let reasons = reasons
            .into_iter()
            .enumerate()
            .filter_map(|(i, (what, why))| {
                let why = model::reason(why)?;
                Some(ui.muted(eid(format!("{key}-cannot-{i}")), format!("{what}: {why}")))
            });
        let chooser = match &self.action_chooser {
            Some((open, chooser)) if *open == c.id => {
                Some(self.action_chooser_card(ui, key, c, chooser.clone(), s, live, cx))
            }
            _ => None,
        };
        // The Arguments field of a program just chosen with "Open an app…".
        let arguments = match self.name.as_ref().map(|n| &n.name_for) {
            Some(NameFor::Launch { id, program }) if *id == c.id => {
                let file = Path::new(program)
                    .file_name()
                    .map_or_else(|| program.clone(), |n| n.to_string_lossy().into_owned());
                let field = self.name_row(ui, &format!("{key}-arguments"), "Add", live, window, cx);
                Some(
                    div()
                        .mt(px(12.))
                        .p(px(14.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(t.line)
                        .bg(t.bg)
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(ui.heading(
                            eid(format!("{key}-arguments-title")),
                            format!("Open {file}"),
                            3,
                        ))
                        .child(ui.muted(eid(format!("{key}-arguments-path")), program.clone()))
                        .child(field),
                )
            }
            _ => None,
        };

        let q = &c.quiet;
        let quiet_switch = ui
            .switch(
                eid(format!("{key}-quiet")),
                q.title.clone(),
                q.detail.clone(),
                q.on,
                q.locked,
            )
            .when(live && !q.locked, |d| {
                let command = q.command.clone();
                d.on_click(cx.listener(move |this, _, _, cx| this.send(command.clone(), cx)))
            });
        let quiet = row(0)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(q.title.clone())
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .child(q.detail.clone()),
                    ),
            )
            .child(quiet_switch);

        div()
            .flex()
            .flex_col()
            .child(ui.label(
                eid(format!("{key}-actions-label")),
                format!("Actions on this {kind}"),
            ))
            .child(actions)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .mt(px(8.))
                    .child(open_app)
                    .child(place)
                    .child(input),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .mt(px(6.))
                    .children(reasons),
            )
            .children(arguments)
            .children(chooser)
            .child(ui.label(eid(format!("{key}-quiet-label")), "Notifications"))
            .child(quiet)
    }

    /// The open "Place an app's windows…" or "Switch a monitor's input…".
    #[allow(clippy::too_many_arguments)]
    fn action_chooser_card(
        &self,
        ui: &Ui,
        key: &str,
        c: &model::ContextCard,
        chooser: ActionChooser,
        s: &Snapshot,
        live: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = ui.t;
        let id = c.id.clone();
        let (title, rows, command): (&str, Vec<Div>, Option<Result<Command, &'static str>>) =
            match chooser {
                ActionChooser::Place {
                    program,
                    screen,
                    area,
                } => {
                    let mut programs: Vec<PathBuf> = c.programs.iter().map(PathBuf::from).collect();
                    if let Some(p) = program.as_ref().filter(|p| !programs.contains(p)) {
                        programs.push(p.clone());
                    }
                    let apps = ui
                        .segments(eid(format!("{key}-place-app")), "App")
                        .flex_wrap()
                        .children(programs.into_iter().enumerate().map(|(i, p)| {
                            let label = p.file_name().map_or_else(
                                || p.display().to_string(),
                                |n| n.to_string_lossy().into_owned(),
                            );
                            let on = program.as_ref() == Some(&p);
                            ui.segment(eid(format!("{key}-place-app-{i}")), label, on)
                                .aria_description(SharedString::from(p.display().to_string()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let p = p.clone();
                                    this.edit_action_chooser(cx, |c| {
                                        if let ActionChooser::Place { program, .. } = c {
                                            *program = Some(p);
                                        }
                                    })
                                }))
                        }))
                        .child(
                            ui.segment(eid(format!("{key}-place-other")), "Other app…", false)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.choose_program(cx, |this, path, cx| {
                                        this.edit_action_chooser(cx, |c| {
                                            if let ActionChooser::Place { program, .. } = c {
                                                *program = Some(path);
                                            }
                                        })
                                    })
                                })),
                        );
                    let screens = ui
                        .segments(eid(format!("{key}-place-screen")), "Monitor")
                        .flex_wrap()
                        .children(model::place_screens(s).into_iter().enumerate().map(
                            |(i, label)| {
                                let n = i + 1;
                                ui.segment(
                                    eid(format!("{key}-place-screen-{n}")),
                                    label,
                                    screen == n,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.edit_action_chooser(cx, |c| {
                                            if let ActionChooser::Place { screen, .. } = c {
                                                *screen = n;
                                            }
                                        })
                                    },
                                ))
                            },
                        ));
                    let areas = ui
                        .segments(eid(format!("{key}-place-area")), "Where")
                        .children(
                            [
                                (Area::Full, "Whole screen"),
                                (Area::Left, "Left half"),
                                (Area::Right, "Right half"),
                            ]
                            .into_iter()
                            .map(|(a, label)| {
                                ui.segment(
                                    eid(format!("{key}-place-area-{label}")),
                                    label,
                                    area == a,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.edit_action_chooser(cx, |c| {
                                            if let ActionChooser::Place { area, .. } = c {
                                                *area = a;
                                            }
                                        })
                                    },
                                ))
                            }),
                        );
                    let command = program
                        .as_ref()
                        .map(|p| model::place_command(&id, p, screen, area));
                    let rows = vec![
                        ui.field("App", apps),
                        ui.field("Monitor", screens),
                        ui.field("Where", areas),
                    ];
                    ("Place an app's windows", rows, command)
                }
                ActionChooser::Input { monitor, input } => {
                    let store = self.store.read(cx);
                    let finding = store.finding_monitors;
                    let note = model::monitors_note(s, finding, store.monitors_error.as_deref());
                    let find = ui
                        .button(eid(format!("{key}-find")), "Find monitors", Kind::Normal)
                        .aria_description("Asks each monitor over DDC/CI; takes a few seconds")
                        .when(finding || !live, |b| b.opacity(0.55))
                        .when(!finding && live, |b| {
                            b.on_click(
                                cx.listener(|this, _, _, cx| this.send(Command::FindMonitors, cx)),
                            )
                        });
                    let mut rows = vec![
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(find)
                            .when_some(note, |d, note| {
                                d.child(ui.muted(eid(format!("{key}-monitors-note")), note))
                            }),
                    ];
                    let monitors = model::monitor_rows(s);
                    let chosen = monitors.iter().find(|m| monitor.as_ref() == Some(&m.key));
                    if !monitors.is_empty() {
                        let list = ui
                            .segments(eid(format!("{key}-input-monitor")), "Monitor")
                            .flex_wrap()
                            .children(monitors.iter().enumerate().map(|(i, m)| {
                                let monitor_key = m.key.clone();
                                let on = chosen.is_some_and(|c| c.key == m.key);
                                ui.segment(
                                    eid(format!("{key}-input-monitor-{i}")),
                                    m.name.clone(),
                                    on,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let k = monitor_key.clone();
                                        this.edit_action_chooser(cx, |c| {
                                            if let ActionChooser::Input { monitor, input } = c {
                                                *monitor = Some(k);
                                                *input = None;
                                            }
                                        })
                                    },
                                ))
                            }));
                        rows.push(ui.field("Monitor", list));
                    }
                    if let Some(m) = chosen {
                        // What the monitor lists first, then the standard
                        // inputs it does not list; one choice across both.
                        let group = |what: &str, label: &str, list: &[(u16, String)]| {
                            ui.segments(eid(format!("{key}-input-{what}")), label.to_string())
                                .flex_wrap()
                                // Wraps within the chooser instead of running past it.
                                .flex_shrink(1.)
                                .min_w(px(0.))
                                .children(list.iter().map(|(value, name)| {
                                    let value = *value;
                                    ui.segment(
                                        eid(format!("{key}-input-{what}-{value}")),
                                        name.clone(),
                                        input == Some(value),
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.edit_action_chooser(cx, |c| {
                                                if let ActionChooser::Input { input, .. } = c {
                                                    *input = Some(value);
                                                }
                                            })
                                        },
                                    ))
                                }))
                        };
                        let listed = match m.inputs.is_empty() {
                            true => ui
                                .muted(
                                    eid(format!("{key}-input-none")),
                                    "This monitor lists no inputs.",
                                )
                                .into_any_element(),
                            false => group("value", "Input", &m.inputs).into_any_element(),
                        };
                        let other = group("other", "Other inputs", &m.other_inputs);
                        rows.push(ui.field("Input", listed));
                        if !m.other_inputs.is_empty() {
                            rows.push(ui.field("Other inputs", other));
                        }
                        rows.push(ui.field(
                            "",
                            ui.muted(eid(format!("{key}-input-now")), m.current.clone()),
                        ));
                    }
                    let command = chosen
                        .zip(input)
                        .map(|(m, value)| model::input_command(&id, &m.key, value));
                    ("Switch a monitor's input", rows, command)
                }
            };
        let ready = command.is_some() && live;
        let add = ui
            .button(eid(format!("{key}-chooser-add")), "Add", Kind::Primary)
            .when(!ready, |b| b.opacity(0.55))
            .when_some(command.filter(|_| live), |b, command| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    this.action_chooser = None;
                    this.send_or_refuse(command.clone(), cx);
                }))
            });
        let cancel = ui
            .button(eid(format!("{key}-chooser-cancel")), "Cancel", Kind::Normal)
            .on_click(cx.listener(|this, _, _, cx| {
                this.action_chooser = None;
                cx.notify();
            }));
        div()
            .mt(px(12.))
            .p(px(14.))
            .rounded(px(8.))
            .border_1()
            .border_color(t.line)
            .bg(t.bg)
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(ui.heading(eid(format!("{key}-chooser-title")), title, 3))
            .children(rows)
            .child(div().flex().gap(px(10.)).child(add).child(cancel))
    }

    /// The name field with its Name label, the button that sends it, Cancel,
    /// and why the last name was refused.
    fn name_row(
        &self,
        ui: &Ui,
        key: &str,
        submit: &str,
        can_send: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(edit) = self.name.as_ref() else {
            return div();
        };
        let t = ui.t;
        let (label, _, _) = edit.name_for.field();
        let hint = edit.name_for.hint(std::env::consts::OS);
        let field = self.name_field(ui, key, edit, window, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_none().text_color(t.muted).child(label))
                    .child(field)
                    .child(
                        ui.button(
                            eid(format!("{key}-submit")),
                            submit.to_string(),
                            Kind::Primary,
                        )
                        .when(!can_send, |b| b.opacity(0.55))
                        .when(can_send, |b| {
                            b.on_click(
                                cx.listener(|this, _, window, cx| this.submit_name(window, cx)),
                            )
                        }),
                    )
                    .child(
                        ui.button(eid(format!("{key}-cancel")), "Cancel", Kind::Normal)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.close_name(window, cx)),
                            ),
                    ),
            )
            .when_some(hint, |d, hint| {
                d.child(ui.muted(eid(format!("{key}-hint")), hint))
            })
            .when_some(edit.error, |d, error| {
                d.child(
                    ui.text(eid(format!("{key}-error")), error)
                        .text_size(px(12.))
                        .text_color(t.bad),
                )
            })
    }

    /// The one-line text field: typed through GPUI's input handler (so input
    /// methods and dead keys work), Backspace, Enter sends, Escape cancels;
    /// the caret stays at the end. Registering the input handler from a
    /// canvas's paint follows GPUI's `examples/input.rs` (see `field.rs`).
    fn name_field(
        &self,
        ui: &Ui,
        key: &str,
        edit: &NameEdit,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = ui.t;
        let focused = self.name_focus.is_focused(window);
        let text = edit.text.text.clone();
        let marked = edit.text.marked.clone().unwrap_or(text.len()..text.len());
        let composing = text[marked.clone()].to_string();
        let (before, after) = (
            text[..marked.start].to_string(),
            text[marked.end..].to_string(),
        );
        let (label, placeholder, _) = edit.name_for.field();
        let width = match edit.name_for {
            NameFor::Launch { .. } => 460.,
            _ => 280.,
        };
        let entity = cx.entity();
        let focus = self.name_focus.clone();
        let input = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx)
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        div()
            .id(eid(key.to_string()))
            .role(Role::TextInput)
            .aria_label(label)
            .aria_value(text.clone())
            .aria_placeholder(placeholder)
            .track_focus(&self.name_focus)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            // With the spacer at the end, a text longer than the field keeps
            // its end, where the caret is, in view.
            .justify_end()
            .overflow_hidden()
            .w(px(width))
            .h(px(30.))
            .px(px(9.))
            .rounded(px(6.))
            .border_1()
            .border_color(if focused { t.accent } else { t.line })
            .bg(t.card)
            .cursor(CursorStyle::IBeam)
            .whitespace_nowrap()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "enter" => this.submit_name(window, cx),
                    "escape" => this.close_name(window, cx),
                    "backspace" => this.edit_name(window, cx, NameText::backspace),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(before)
            .when(!composing.is_empty(), |d| {
                d.child(div().underline().child(composing))
            })
            .child(after)
            .when(focused, |d| {
                d.child(div().flex_none().w(px(1.5)).h(px(16.)).bg(t.fg))
            })
            .when(text.is_empty(), |d| {
                d.child(div().text_color(t.muted).child(placeholder))
            })
            .child(div().flex_1())
            .child(input)
    }

    fn chooser_card(
        &self,
        ui: &Ui,
        s: &Snapshot,
        c: Chooser,
        live: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let os = std::env::consts::OS;
        let kind = model::device_kind(os);
        let devices = model::chooser_devices(s);
        let device = if devices.is_empty() {
            ui.muted("chooser-no-device", "No paired device is online.")
                .into_any_element()
        } else {
            ui.segments("chooser-device", "Device")
                .flex_wrap()
                .children(devices.iter().map(|p| {
                    let id = p.peer.id;
                    ui.segment(
                        eid(format!("chooser-device-{id}")),
                        p.peer.name.clone(),
                        c.peer == Some(id),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.edit_chooser(cx, |c| {
                            if c.peer != Some(id) {
                                c.peer = Some(id);
                                // Its screens are another device's.
                                if matches!(c.what, ShowWhat::Screen(_)) {
                                    c.what = ShowWhat::DEFAULT;
                                }
                            }
                        })
                    }))
                }))
                .into_any_element()
        };
        let monitor = ui.segments("chooser-monitor", "Monitor here").children(
            (1..=s.local_screens.len()).map(|n| {
                ui.segment(
                    eid(format!("chooser-monitor-{n}")),
                    format!("Monitor {n}"),
                    c.monitor == n,
                )
                .on_click(
                    cx.listener(move |this, _, _, cx| this.edit_chooser(cx, |c| c.monitor = n)),
                )
            }),
        );
        let screens = c
            .peer
            .map(|id| model::peer_screen_labels(s, &id))
            .unwrap_or_default();
        let is_virtual = matches!(c.what, ShowWhat::Virtual { .. });
        let what = ui
            .segments("chooser-what", "What")
            .flex_wrap()
            .child(
                ui.segment("chooser-what-virtual", "A new virtual display", is_virtual)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.edit_chooser(cx, |c| {
                            if !matches!(c.what, ShowWhat::Virtual { .. }) {
                                c.what = ShowWhat::DEFAULT;
                            }
                        })
                    })),
            )
            .children(screens.into_iter().enumerate().map(|(i, label)| {
                let k = i + 1;
                ui.segment(
                    eid(format!("chooser-what-screen-{k}")),
                    label,
                    c.what == ShowWhat::Screen(k),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.edit_chooser(cx, |c| c.what = ShowWhat::Screen(k))
                }))
            }));
        let mut rows = vec![
            ui.field("Device", device),
            ui.field("Monitor here", monitor),
            ui.field("What", what),
        ];
        if let ShowWhat::Virtual { size, hz, hidpi } = c.what {
            let own = s
                .local_screens
                .get(c.monitor.wrapping_sub(1))
                .map(|m| (m.width, m.height));
            let sizes = ui.segments("chooser-size", "Size").flex_wrap().children(
                model::size_choices(s, c.monitor).into_iter().map(|(w, h)| {
                    let is_own = own == Some((w, h));
                    let label = if is_own {
                        format!("{}, the monitor's", model::size_label(w, h))
                    } else {
                        model::size_label(w, h)
                    };
                    ui.segment(
                        eid(format!("chooser-size-{w}x{h}")),
                        label,
                        size.or(own) == Some((w, h)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.edit_chooser(cx, |c| {
                            if let ShowWhat::Virtual { size, .. } = &mut c.what {
                                *size = (!is_own).then_some((w, h));
                            }
                        })
                    }))
                }),
            );
            let rates = ui
                .segments("chooser-rate", "Rate")
                .children(model::RATES.into_iter().map(|r| {
                    ui.segment(eid(format!("chooser-rate-{r}")), format!("{r} Hz"), hz == r)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.edit_chooser(cx, |c| {
                                if let ShowWhat::Virtual { hz, .. } = &mut c.what {
                                    *hz = r;
                                }
                            })
                        }))
                }));
            let sharp = ui
                .switch(
                    "chooser-hidpi",
                    "Sharp text (HiDPI)",
                    model::HIDPI_NOTE,
                    hidpi,
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.edit_chooser(cx, |c| {
                        if let ShowWhat::Virtual { hidpi, .. } = &mut c.what {
                            *hidpi = !*hidpi;
                        }
                    })
                }));
            rows.push(ui.field("Size", sizes));
            rows.push(ui.field("Rate", rates));
            rows.push(ui.field("Sharp text (HiDPI)", sharp));
        }
        let command = c
            .peer
            .and_then(|id| model::show_command(s, id, c.monitor, c.what));
        let note = if !s.running.display_viewer {
            Some(format!("This {kind} cannot show displays of peers."))
        } else {
            c.peer
                .zip(command.as_ref())
                .map(|(id, command)| model::show_note(s, &id, command, os))
        };
        let command = command.filter(|_| live && s.running.display_viewer);
        let show = ui
            .button("chooser-show", "Show", Kind::Primary)
            .when(command.is_none(), |b| b.opacity(0.55))
            .when_some(command, |b, command| {
                let bridge = self.bridge.clone();
                b.on_click(cx.listener(move |this, _, _, cx| {
                    bridge.run(&command);
                    this.chooser = None;
                    cx.notify();
                }))
            });
        let cancel = ui
            .button("chooser-cancel", "Cancel", Kind::Normal)
            .on_click(cx.listener(|this, _, _, cx| {
                this.chooser = None;
                cx.notify();
            }));
        ui.card()
            .p(px(16.))
            .mt(px(14.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(ui.heading("chooser-title", "Show a display", 3))
            .children(rows)
            .when_some(note, |d, note| d.child(ui.muted("chooser-note", note)))
            .child(div().flex().gap(px(10.)).child(show).child(cancel))
    }

    fn keymaps(&mut self, ui: &Ui, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return self.waiting(ui, Page::KeyMaps);
        };
        let live = store.state == ServiceState::Connected;
        let bridge = store.bridge.clone();
        let t = ui.t;
        let kind = model::device_kind(std::env::consts::OS);
        let title = ui.heading("page-title", "Key maps", 1);
        let Some(id) = self.select_valid(&s) else {
            return div()
                .child(title)
                .child(ui.muted("no-paired", "No paired devices yet.").mt(px(2.)))
                .into_any_element();
        };
        let name = model::peer_name(&s, &id);

        let selector = ui.segments("keymap-device", "Device").flex_wrap().children(
            model::paired_in_order(&s).into_iter().map(|p| {
                let pid = p.peer.id;
                ui.segment(
                    eid(format!("keymap-device-{pid}")),
                    p.peer.name.clone(),
                    pid == id,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(pid);
                    this.confirm_unpair = false;
                    cx.notify();
                }))
            }),
        );
        let header = div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(12.))
            .child(
                div().flex().flex_col().min_w(px(0.)).child(title).child(
                    ui.muted(
                        "keymap-sub",
                        format!(
                            "Keys this {kind} sends to {name}. Changes apply the next time control starts."
                        ),
                    )
                    .mt(px(2.)),
                ),
            )
            .child(selector);

        let presets = div().grid().grid_cols(3).gap(px(10.)).mt(px(14.)).children(
            model::preset_rows(&s, id)
                .into_iter()
                .enumerate()
                .map(|(i, row)| {
                    ui.check(eid(format!("preset-{i}")), row.title, row.detail, row.on)
                        .when(live, |d| d.on_click(on_run(&bridge, row.toggle)))
                }),
        );

        let mac = model::fkeys_mac(&s, &id);
        let fkeys = |mac: bool| Command::KeymapFkeys { peer: id, mac };
        let fkeys_choice = ui
            .segments("fkeys", "F1 to F12")
            .child(
                ui.segment("fkeys-plain", "Plain F keys", !mac)
                    .when(live && mac, |d| d.on_click(on_run(&bridge, fkeys(false)))),
            )
            .child(
                ui.segment("fkeys-mac", "Mac functions", mac)
                    .when(live && !mac, |d| d.on_click(on_run(&bridge, fkeys(true)))),
            );
        let legend = model::mac_fkey_legend();
        let key = |i: usize, function: &String| {
            div()
                .id(eid(format!("fkey-{i}")))
                .role(Role::Label)
                .aria_label(SharedString::from(format!("F{}: {function}", i + 1)))
                .flex()
                .flex_col()
                .items_center()
                .flex_1()
                .min_w(px(0.))
                .p(px(6.))
                .rounded(px(6.))
                .border_1()
                .border_color(t.line)
                .bg(t.bg)
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("F{}", i + 1)),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(t.muted)
                        .child(function.clone()),
                )
        };
        let fkeys_card = ui
            .card()
            .p(px(16.))
            .mt(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(ui.label("fkeys-label", "F1 to F12").mt(px(0.)).mb(px(0.)))
                    .child(fkeys_choice),
            )
            .when(mac, |d| {
                d.child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .mt(px(12.))
                        .children(legend.iter().enumerate().take(6).map(|(i, f)| key(i, f))),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .mt(px(6.))
                        .children(legend.iter().enumerate().skip(6).map(|(i, f)| key(i, f))),
                )
                .child(
                    ui.muted("fkeys-note", "A single-key entry below wins over this row.")
                        .mt(px(10.)),
                )
            });

        let rows = model::key_rows(&s, id);
        let none = rows.is_empty();
        let keys = ui
            .card()
            .children(rows.into_iter().enumerate().map(|(i, row)| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .px(px(16.))
                    .py(px(9.))
                    .when(i > 0, |d| d.border_t_1().border_color(t.line))
                    .child(
                        ui.text(
                            eid(format!("key-{i}")),
                            format!("{} → {}", row.from, row.to),
                        )
                        .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        ui.button(eid(format!("key-remove-{i}")), "Remove", Kind::Normal)
                            .aria_label(SharedString::from(format!("Remove {}", row.from)))
                            .when(live, |b| b.on_click(on_run(&bridge, row.remove))),
                    )
            }))
            .when(none, |d| {
                d.child(
                    ui.muted("no-keys", "No single keys changed.")
                        .px(px(16.))
                        .py(px(11.)),
                )
            });

        div()
            .flex()
            .flex_col()
            .child(header)
            .child(presets)
            .child(
                ui.muted(
                    "presets-note",
                    "Ticking or unticking a preset rebuilds the map from the ticked presets; it replaces single keys.",
                )
                .mt(px(8.)),
            )
            .child(fkeys_card)
            .child(ui.label("keys-label", "Single keys"))
            .child(keys)
            .child(
                ui.muted(
                    "keys-add",
                    format!(
                        "To add a key, use the console: wsf console keymap {} set <key> <key>",
                        id.short()
                    ),
                )
                .mt(px(8.)),
            )
            .into_any_element()
    }

    fn diagnostics(&self, ui: &Ui, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let Some(s) = store.snapshot.clone() else {
            return self.waiting(ui, Page::Diagnostics);
        };
        let t = ui.t;
        let os = std::env::consts::OS;

        let header = div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(ui.heading("page-title", "Diagnostics", 1))
                    .child(
                        ui.muted("diag-sub", model::diagnostics_header(&s, os))
                            .mt(px(2.)),
                    ),
            )
            .child(
                ui.button("copy-report", "Copy a report", Kind::Normal)
                    .on_click(cx.listener(|this, _, _, cx| this.copy_report(cx))),
            );
        let abilities = ui.card().w(px(400.)).flex_none().children(
            model::ability_rows(&s, os)
                .into_iter()
                .enumerate()
                .map(|(i, row)| {
                    let spoken = format!("{}: {}, {}", row.title, row.status.word(), row.reason);
                    div()
                        .flex()
                        .items_start()
                        .gap(px(12.))
                        .px(px(16.))
                        .py(px(10.))
                        .when(i > 0, |d| d.border_t_1().border_color(t.line))
                        .child(
                            ui.status(eid(format!("ability-{i}")), row.status)
                                .aria_label(SharedString::from(spoken)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w(px(0.))
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(row.title))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.muted)
                                        .child(row.reason),
                                ),
                        )
                }),
        );

        let filter = self.events;
        let filters =
            ui.segments("event-filter", "Show events")
                .children(LineFilter::ALL.into_iter().map(|f| {
                    ui.segment(eid(format!("events-{}", f.title())), f.title(), f == filter)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.events = f;
                            cx.notify();
                        }))
                }));
        let tz = TimeZone::system();
        let lines = model::filtered_lines(&s.lines, filter);
        let none = lines.is_empty();
        let log = div()
            .id("events")
            .role(Role::List)
            .aria_label("Events")
            .flex()
            .flex_col()
            .gap(px(2.))
            .mt(px(10.))
            .text_size(px(12.))
            .children(lines.into_iter().enumerate().map(|(i, line)| {
                let time = model::clock(line.time_ms, &tz);
                div()
                    .id(eid(format!("event-{i}")))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(format!("{time} {}", line.text)))
                    .flex()
                    .gap(px(10.))
                    .child(div().flex_none().w(px(58.)).text_color(t.muted).child(time))
                    .child(div().flex_1().min_w(px(0.)).child(line.text.clone()))
            }))
            .when(none, |d| d.child(ui.muted("no-events", "No events yet.")));
        let events = ui
            .card()
            .p(px(16.))
            .flex_1()
            .min_w(px(0.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Events"))
                    .child(filters),
            )
            .child(log);

        div()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(16.))
                    .mt(px(14.))
                    .child(abilities)
                    .child(events),
            )
            .into_any_element()
    }

    /// Writes the report to the clipboard; it holds no pairing code.
    fn copy_report(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let report = store
            .snapshot
            .as_ref()
            .map(|s| model::report(s, &TimeZone::system()));
        let Some(report) = report else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(report));
        self.store.update(cx, |s, cx| {
            s.notice = Some(Notice::new(false, "Copied a report to the clipboard."));
            cx.notify();
        });
    }
}

/// Files of the Clipboard page, one row each: what happened, how far it is, and
/// Cancel or "Show in folder".
fn file_card(ui: &Ui, label: &'static str, rows: Vec<FileRow>, bridge: &Bridge, live: bool) -> Div {
    let t = ui.t;
    let count = rows.len();
    let rows = rows.into_iter().enumerate().map(|(i, row)| {
        let key = row.key;
        let action = match (row.cancel, row.reveal) {
            (Some(cancel), _) => Some(
                ui.button(eid(format!("{key}-cancel")), "Cancel", Kind::Normal)
                    .aria_label(SharedString::from(format!("Cancel {}", row.title)))
                    .when(live, |b| {
                        let bridge = bridge.clone();
                        b.on_click(move |_, _, _| bridge.run(&cancel))
                    }),
            ),
            (None, Some(path)) => Some(
                ui.button(eid(format!("{key}-reveal")), "Show in folder", Kind::Normal)
                    .on_click(move |_, _, cx| cx.reveal_path(&path)),
            ),
            (None, None) => None,
        };
        let bar = row
            .progress
            .map(|done| progress_bar(ui, format!("{key}-bar"), &row.title, done));
        div()
            .id(eid(key.clone()))
            .role(Role::ListItem)
            .aria_position_in_set(i + 1)
            .aria_size_of_set(count)
            .px(px(16.))
            .py(px(11.))
            .when(i > 0, |d| d.border_t_1().border_color(t.line))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                ui.text(eid(format!("{key}-title")), row.title)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(
                                ui.muted(eid(format!("{key}-detail")), row.detail)
                                    .when(row.warn, |d| d.text_color(t.warn)),
                            ),
                    )
                    .when(!row.when.is_empty(), |d| {
                        d.child(ui.muted(eid(format!("{key}-when")), row.when).flex_none())
                    })
                    .children(action),
            )
            .children(bar)
    });
    ui.card().child(
        div()
            .id(eid(format!("list-{label}")))
            .role(Role::List)
            .aria_label(label)
            .children(rows),
    )
}

/// The clipboard history, one row each: what was copied, where it came from and
/// went, and "Copy".
fn clip_card(
    ui: &Ui,
    rows: Vec<ClipRow>,
    thumbnails: &HashMap<u32, Option<Arc<Image>>>,
    bridge: &Bridge,
    live: bool,
) -> Div {
    let t = ui.t;
    let count = rows.len();
    let rows = rows.into_iter().enumerate().map(|(i, row)| {
        let key = format!("clip-{}", row.id);
        let copy = row.copy.map(|command| {
            let bridge = bridge.clone();
            ui.button(eid(format!("{key}-copy")), "Copy", Kind::Normal)
                .aria_label(SharedString::from(format!("Copy again: {}", row.title)))
                .when(live, |b| b.on_click(move |_, _, _| bridge.run(&command)))
        });
        // Its place stays free until the picture is here.
        let picture = row.thumbnail.then(|| {
            let image = thumbnails.get(&row.id).cloned().flatten();
            div()
                .flex_none()
                .w(px(120.))
                .h(px(75.))
                .rounded(px(5.))
                .overflow_hidden()
                .bg(t.side)
                .children(image.map(|image| img(image).size_full().object_fit(ObjectFit::Contain)))
        });
        let problems = row.problems.into_iter().enumerate().map(|(n, why)| {
            ui.muted(eid(format!("{key}-problem-{n}")), why)
                .text_color(t.warn)
        });
        div()
            .id(eid(key.clone()))
            .role(Role::ListItem)
            .aria_position_in_set(i + 1)
            .aria_size_of_set(count)
            .flex()
            .items_center()
            .gap(px(16.))
            .px(px(16.))
            .py(px(11.))
            .when(i > 0, |d| d.border_t_1().border_color(t.line))
            .children(picture)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        ui.text(eid(format!("{key}-title")), row.title)
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_clamp(2)
                            .text_ellipsis(),
                    )
                    .child(ui.muted(eid(format!("{key}-detail")), row.detail))
                    .children(problems),
            )
            .child(ui.muted(eid(format!("{key}-when")), row.when).flex_none())
            .children(copy)
    });
    ui.card().child(
        div()
            .id("list-copied-rows")
            .role(Role::List)
            .aria_label("Copied")
            .children(rows),
    )
}

/// How far something is, `done` from 0 to 1.
fn progress_bar(ui: &Ui, id: String, label: &str, done: f32) -> Stateful<Div> {
    let done = done.clamp(0.0, 1.0);
    div()
        .id(eid(id))
        .role(Role::ProgressIndicator)
        .aria_label(SharedString::from(label.to_string()))
        .aria_min_numeric_value(0.0)
        .aria_max_numeric_value(100.0)
        .aria_numeric_value(f64::from((done * 100.0).round()))
        .mt(px(8.))
        .h(px(6.))
        .rounded_full()
        .bg(ui.t.side)
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(ui.t.accent)
                .w(gpui::relative(done)),
        )
}

/// A display of the Displays page: what it is, its state, its configuration
/// and its counters, with Stop showing for one shown here.
fn display_card(ui: &Ui, key: &str, row: DisplayRow, bridge: &Bridge, live: bool) -> Div {
    let stop_label = SharedString::from(format!("Stop showing: {}", row.title));
    ui.card()
        .p(px(16.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.))
                        .child(
                            ui.text(eid(format!("{key}-title")), row.title)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(ui.muted(eid(format!("{key}-target")), row.target)),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(10.))
                        .child(ui.chip(eid(format!("{key}-state")), row.state))
                        .when_some(row.stop, |d, stop| {
                            d.child(
                                ui.button(eid(format!("{key}-stop")), "Stop showing", Kind::Normal)
                                    .aria_label(stop_label)
                                    .when(live, |b| b.on_click(on_run(bridge, stop))),
                            )
                        }),
                ),
        )
        .when_some(row.config, |d, config| {
            d.child(ui.muted(eid(format!("{key}-config")), config).mt(px(6.)))
        })
        .children(row.stats.into_iter().enumerate().map(|(i, line)| {
            // Continuation lines stand under the text after "measured:".
            let indent = line.starts_with(' ');
            ui.muted(eid(format!("{key}-stat-{i}")), line.trim().to_string())
                .when(indent, |d| d.pl(px(72.)))
        }))
}

/// The platform's text input (typing, input methods, dead keys) reaches the
/// name field of the Contexts page through this, while it has the focus.
impl EntityInputHandler for MainWindow {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (text, actual) = self.name.as_ref()?.text.text_for(range);
        *adjusted = Some(actual);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        // The caret is always at the end.
        let end = self.name.as_ref()?.text.len_utf16();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.name.as_ref()?.text.marked_utf16()
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_name(window, cx, |text| text.marked = None);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_name(window, cx, |t| t.replace(range, text, false));
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_name(window, cx, |t| t.replace(range, text, true));
    }

    /// The whole field: input methods place their window beside it.
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    /// No positioning with the mouse.
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// Runs `work` on a thread of its own, never on GPUI's, then `then` with its result on the
/// store.
fn in_background<T: Send + 'static>(
    cx: &mut Context<Store>,
    work: impl FnOnce() -> T + Send + 'static,
    then: impl FnOnce(&mut Store, T, &mut Context<Store>) + 'static,
) {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(work());
    });
    cx.spawn(async move |this, cx| {
        if let Ok(result) = rx.recv().await {
            let _ = this.update(cx, |s, cx| {
                then(s, result, cx);
                cx.notify();
            });
        }
    })
    .detach();
}

/// One sound of the Sound page: its switch and state, and while it is on its
/// volume, mute, destination and counters.
fn sound_row<F>(
    ui: &Ui,
    key: &str,
    row: &model::SoundRow,
    first: bool,
    live: bool,
    run: &impl Fn(Command) -> F,
) -> Div
where
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    let t = ui.t;
    let title = row.title.clone();
    let detail = row.state.clone().unwrap_or_else(|| match row.locked {
        true => "This device cannot play sound".into(),
        false => "Not played here".into(),
    });
    let switch = ui
        .switch(
            eid(format!("{key}-play")),
            format!("Play {title} here"),
            detail.clone(),
            row.on,
            row.locked,
        )
        .when(live && !row.locked, |d| d.on_click(run(row.toggle())));
    let top = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w(px(0.))
                .child(
                    ui.text(eid(format!("{key}-title")), title.clone())
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(ui.muted(eid(format!("{key}-state")), detail)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.muted)
                        .child("Play here"),
                )
                .child(switch),
        );
    let step = |louder: bool| {
        let (label, name) = if louder {
            ("+", "Louder")
        } else {
            ("−", "Quieter")
        };
        let command = row.volume(louder);
        ui.button(
            eid(format!("{key}-{}", name.to_lowercase())),
            label,
            Kind::Normal,
        )
        .aria_label(SharedString::from(format!("{name}: {title}")))
        .when(command.is_none(), |b| b.opacity(0.55))
        .when_some(command.filter(|_| live), |b, command| {
            b.on_click(run(command))
        })
    };
    let volume = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().text_color(t.muted).child("Volume"))
        .child(step(false))
        .child(
            ui.text(eid(format!("{key}-volume")), row.volume.to_string())
                .w(px(28.))
                .flex()
                .justify_center(),
        )
        .child(step(true));
    let mute = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().text_color(t.muted).child("Mute"))
        .child(
            ui.switch(
                eid(format!("{key}-mute")),
                format!("Mute {title}"),
                "Silent, keeping the volume",
                row.muted,
                false,
            )
            .when(live, |d| d.on_click(run(row.mute()))),
        );
    let play_on = row.play_on.clone().map(|locked| {
        let choice = |to: Destination, label: &'static str| {
            let picked = row.to == to;
            ui.segment(eid(format!("{key}-to-{}", to.word())), label, picked)
                .when(locked.is_some(), |d| d.opacity(0.55))
                .when(live && locked.is_none() && !picked, |d| {
                    d.on_click(run(row.play_on(to)))
                })
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().text_color(t.muted).child("Play on"))
            .child(
                ui.segments(eid(format!("{key}-to")), format!("Play {title} on"))
                    .child(choice(Destination::Speakers, "Speakers"))
                    .child(choice(Destination::VirtualMicrophone, "Virtual microphone")),
            )
            .when_some(locked, |d, why| {
                d.child(ui.muted(eid(format!("{key}-to-why")), why))
            })
    });
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .px(px(16.))
        .py(px(12.))
        .when(!first, |d| d.border_t_1().border_color(t.line))
        .child(top)
        .when(row.on, |d| {
            d.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(22.))
                    .child(volume)
                    .child(mute)
                    .children(play_on),
            )
        })
        .children(
            row.stats
                .iter()
                .enumerate()
                .map(|(i, line)| ui.muted(eid(format!("{key}-stat-{i}")), line.clone())),
        )
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point};

    use super::*;

    /// The pages share one scrolling element, so its position must not carry over to another page.
    #[gpui::test]
    fn a_page_opens_at_its_top_and_keeps_its_place_while_it_refreshes(cx: &mut TestAppContext) {
        let store = cx.new(|_| Store::new(Bridge::detached(), None, true));
        // So low that every page is taller than the window, even without a service.
        let window = cx.open_window(size(px(900.), px(100.)), |window, cx| {
            MainWindow::new(store.clone(), window, cx)
        });
        let view = window.root(cx).unwrap();
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let top = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| -v.scroll.offset().y);

        cx.simulate_event(ScrollEvent {
            position: point(px(500.), px(50.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-20.))),
            ..Default::default()
        });
        assert_eq!(top(cx), px(20.));
        store.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(top(cx), px(20.));

        // The second tab of the rail.
        cx.simulate_click(point(px(60.), px(62.)), Modifiers::none());
        view.read_with(cx, |v, _| {
            assert_eq!(v.page.title(), Page::Clipboard.title());
            // This page could have kept the old position.
            assert!(v.scroll.max_offset().y >= px(20.));
        });
        assert_eq!(top(cx), px(0.));
    }

    /// The message about a sent file must never outlive the file: not the text
    /// of the service's reply, and not a result that went well.
    #[gpui::test]
    fn a_sent_file_is_followed_and_its_message_goes_away(cx: &mut TestAppContext) {
        use wsf_core::files::{Direction, Problem, TransferState, queued_line};

        use crate::model::tests::{online_mac, snapshot, transfer};

        let mut store = Store::new(Bridge::detached(), None, true);
        let peer = online_mac().peer.id;
        let with = |files: &[(u32, TransferState)]| {
            let mut s = snapshot(vec![online_mac()]);
            let one = |(id, state): &(u32, TransferState)| {
                transfer(*id, Direction::Outgoing, "holiday.mov", *state)
            };
            s.transfers = files.iter().map(one).collect();
            FromService::Snapshot(Box::new(s))
        };
        let reply = |path: &str, result: Result<String, String>| {
            let command = model::send_file_command(peer, Path::new(path)).unwrap();
            FromService::Reply {
                line: command.line(),
                result,
            }
        };
        let texts = |store: &Store, page, after: u64| {
            let now = Instant::now() + Duration::from_secs(after);
            let notices = store.send_notices(page, now).into_iter();
            notices.map(|(_, n)| n.text).collect::<Vec<_>>()
        };
        store.apply(with(&[]));
        store.apply(FromService::State(ServiceState::Connected));

        store.send_files(peer, &["/tmp/a".into()]);
        store.apply(reply("/tmp/a", Ok(queued_line(4, "Mac"))));
        assert!(store.notice.is_none(), "the reply is no message");
        store.apply(with(&[(4, TransferState::Running)]));
        let sending = ["Sending holiday.mov to Mac: 35%"];
        assert_eq!(texts(&store, Page::Devices, 60), sending);
        assert!(texts(&store, Page::Clipboard, 0).is_empty());
        // A second choice joins the running one; one of its files fails at once.
        store.send_files(peer, &["/tmp/b".into(), "/tmp/c".into()]);
        store.apply(reply("/tmp/b", Ok(queued_line(5, "Mac"))));
        store.apply(reply("/tmp/c", Err("not a file".into())));
        assert!(store.notice.as_ref().is_some_and(|n| n.error));
        let (sent, waits) = (TransferState::Sent, TransferState::Waiting);
        store.apply(with(&[(4, sent), (5, waits)]));
        let two = ["Sending 2 files to Mac: 1 of 2 sent"];
        assert_eq!(texts(&store, Page::Devices, 0), two);
        store.apply(with(&[(4, sent), (5, sent)]));
        assert_eq!(
            texts(&store, Page::Clipboard, 0),
            ["Sent 2 files to Mac"],
            "the result shows on every page"
        );
        assert!(texts(&store, Page::Devices, 9).is_empty());

        // A new choice after that is a message of its own; a failure stays.
        store.send_files(peer, &["/tmp/d".into()]);
        store.apply(reply("/tmp/d", Ok(queued_line(6, "Mac"))));
        let failed = TransferState::Failed(Problem::Disconnected);
        store.apply(with(&[(4, sent), (5, sent), (6, failed)]));
        assert_eq!(
            texts(&store, Page::Devices, 3600),
            ["holiday.mov was not sent"]
        );

        // Its button removes it.
        let store = cx.new(|_| store);
        let window = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            MainWindow::new(store.clone(), window, cx)
        });
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let button = cx.debug_bounds("sent-1-close").unwrap();
        cx.simulate_click(button.center(), Modifiers::none());
        store.read_with(cx, |s, _| assert_eq!(texts(s, Page::Devices, 9).len(), 0));
    }

    /// The drawing of the monitors computes its own width in pixels: it must end
    /// where the page ends, in a maximized window and in the smallest one.
    #[gpui::test]
    fn the_drawing_of_the_monitors_is_as_wide_as_the_page(cx: &mut TestAppContext) {
        for width in [2560., 900.] {
            let store = cx.new(|_| {
                let mut store = Store::new(Bridge::detached(), None, true);
                let snapshot = crate::model::tests::snapshot(Vec::new());
                store.apply(FromService::Snapshot(Box::new(snapshot)));
                store
            });
            let window = cx.open_window(size(px(width), px(720.)), |window, cx| {
                let mut view = MainWindow::new(store, window, cx);
                view.show(Page::Arrangement, true);
                view
            });
            let cx = &mut VisualTestContext::from_window(window.into(), cx);
            cx.run_until_parked();
            let page = cx.debug_bounds("page").unwrap();
            let canvas = cx.debug_bounds("canvas").unwrap();
            assert_eq!((canvas.left(), canvas.right()), (page.left(), page.right()));
        }
    }
}
