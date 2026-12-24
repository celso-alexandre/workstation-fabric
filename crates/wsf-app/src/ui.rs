//! The main window's state: the [`Store`] shared with the tray, the pages and
//! what is open on them. [`shell`] draws the window around a page, the other
//! modules a page each, all with the design system in [`kit`]. What they say
//! comes from [`crate::model`].

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Image, ImageFormat, KeyBinding, PathPromptOptions,
    Point, SharedString, Subscription, Task, TitlebarOptions, Window, WindowAppearance,
    WindowBounds, WindowHandle, WindowOptions, actions, prelude::*, size,
};
use wsf_core::DeviceId;
use wsf_core::audio::AudioSource;
use wsf_core::control::{MAX_LINES, PairingPrompt, Snapshot};
use wsf_core::desktop::Area;
use wsf_core::files::queued_id;
use wsf_platform::Accessibility;

use wsf_update::install::{self, Done, Installed, Ready};
use wsf_update::{Https, Report};

use crate::appearance::{Appearance, Role as ColorRole};
use crate::bridge::{Bridge, FromService, ServiceState, ToService};
use crate::field::NameText;
use crate::i18n::{self, Language};
use crate::model::{
    self, Command, LineFilter, NameFor, SendNotice, SentFiles, ShowWhat, StartAtSignIn,
};
use crate::tr;

mod arrangement;
mod art;
mod clipboard;
mod contexts;
mod devices;
mod diagnostics;
mod dialogs;
mod displays;
mod guide;
mod icons;
mod keymaps;
mod kit;
mod look;
mod settings;
mod shell;
mod sound;
mod text;

use shell::OpenMenu;

actions!(wsf_app, [FocusNext, FocusPrev]);

/// Tab and Shift+Tab move the focus through the window.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrev, None),
    ]);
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
    /// The line that takes the change back.
    undo: Option<Command>,
}

impl Notice {
    pub fn new(error: bool, text: impl Into<String>) -> Notice {
        Notice {
            error,
            text: text.into(),
            since: Instant::now(),
            undo: None,
        }
    }

    fn expired(&self, now: Instant) -> bool {
        !self.error && now >= self.since + model::NOTICE_TIME
    }
}

/// A console line whose effect is not in a snapshot yet.
struct Waiting {
    line: String,
    /// When the service took it; its snapshot follows.
    taken: Option<Instant>,
}

/// How long after the service took a change the app still waits for a snapshot
/// that shows it. A change that changes nothing brings none.
const SETTLE: Duration = Duration::from_secs(3);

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
    /// The Windows lock screen service (D85).
    pub lock_screen: model::LockScreenService,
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
    /// Changes of access, control and pairing the service has not confirmed.
    waiting: Vec<Waiting>,
    /// A placement on its way: its line, what takes it back, and the message
    /// once the service took it.
    placing: Option<(String, Command, String)>,
    /// Volumes set here that no snapshot shows yet.
    volumes: Vec<(DeviceId, AudioSource, u8, Instant)>,
    /// The theme, the text and the layout (Settings > Appearance).
    pub appearance: Appearance,
    /// Whether the saved look may be replaced ([`Loaded::may_save`]).
    ///
    /// [`Loaded::may_save`]: crate::appearance::Loaded::may_save
    may_save_look: bool,
    /// What the OS asks of every app.
    pub system: Accessibility,
    /// Whether the window asks the OS for that; the app sets it. Views drawn for
    /// tests and renders ask nobody.
    pub follow_system: bool,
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
            lock_screen: model::LockScreenService::default(),
            home: None,
            app_lock: None,
            app_args: Vec::new(),
            ready: None,
            context_sent: None,
            save_context: false,
            finding_monitors: false,
            monitors_error: None,
            waiting: Vec::new(),
            placing: None,
            volumes: Vec::new(),
            appearance: Appearance::default(),
            may_save_look: true,
            system: Accessibility::default(),
            follow_system: false,
        }
    }

    /// Reads the saved appearance of this home, before the window opens.
    pub fn load_appearance(&mut self, home: &Path) {
        let loaded = Appearance::load(home);
        self.appearance = loaded.look;
        self.may_save_look = loaded.may_save;
        self.home = Some(home.to_path_buf());
        if let Some(note) = loaded.note {
            self.notice = Some(Notice::new(true, note));
        }
    }

    /// Shows and keeps another language; `None`: the system's.
    pub fn set_language(&mut self, language: Option<Language>) {
        self.appearance.language = language;
        i18n::set(language);
        self.save_appearance();
    }

    /// Keeps the appearance as it is now. In a view without a home, nothing.
    fn save_appearance(&mut self) {
        let Some(home) = self.home.as_ref().filter(|_| self.may_save_look) else {
            return;
        };
        if let Err(why) = self.appearance.save(home) {
            self.notice = Some(Notice::new(true, why));
        }
    }

    /// Whether the service has not confirmed this change yet. A control that
    /// waits keeps showing what is, not what was asked.
    fn is_waiting(&self, command: &Command) -> bool {
        let line = command.line();
        self.waiting.iter().any(|w| w.line == line)
    }

    /// Drops changes that were taken a while ago without a new snapshot.
    fn settle(&mut self, now: Instant) {
        let fresh = |at: Instant| now < at + SETTLE;
        self.waiting.retain(|w| w.taken.is_none_or(fresh));
        self.volumes.retain(|v| fresh(v.3));
    }

    fn is_settling(&self) -> bool {
        !self.waiting.is_empty() || !self.volumes.is_empty()
    }

    /// Puts a device beside an edge, or nowhere, and offers the way back once
    /// the service did it.
    fn place(&mut self, command: &Command, back: Command, text: String) {
        self.placing = Some((command.line(), back, text));
        self.run(command);
    }

    /// Sets a volume. The slider shows it at once; a snapshot, a refusal or
    /// [`SETTLE`] ends that.
    fn set_volume(&mut self, peer: DeviceId, source: AudioSource, volume: u8) {
        self.volumes.retain(|v| (v.0, v.1) != (peer, source));
        self.volumes.push((peer, source, volume, Instant::now()));
        self.run(&Command::Volume {
            peer,
            source,
            volume,
        });
    }

    /// The volume to show: the one just set here, else the service's.
    fn volume(&self, peer: DeviceId, source: AudioSource, known: u8) -> u8 {
        let mut set = self.volumes.iter();
        set.find(|v| (v.0, v.1) == (peer, source))
            .map_or(known, |v| v.2)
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
        if command.needs_confirmation() {
            self.waiting.push(Waiting {
                line: command.line(),
                taken: None,
            });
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
                    self.start.error = Some(tr!(
                        "Cannot make it start in the tray: {why}.",
                        why = said(e)
                    ));
                }
            }
            Err(e) => {
                self.start = StartAtSignIn {
                    on: None,
                    error: Some(tr!("Not available here: {why}.", why = said(e))),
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
                error: Some(tr!(
                    "Cannot read {path}: {why}.",
                    path = entry.location(),
                    why = said(e)
                )),
            },
        };
    }

    /// Writes or removes the sign-in entry, then reads it again.
    pub fn toggle_start_at_sign_in(&mut self) {
        let (Some(entry), Some(on)) = (&self.autostart, self.start.on) else {
            return;
        };
        let failed = entry.set(!on).err().map(|e| match on {
            true => tr!("Cannot turn it off: {why}.", why = said(e)),
            false => tr!("Cannot turn it on: {why}.", why = said(e)),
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

    /// Reads whether the lock screen service is installed (Windows, at start
    /// and after each change).
    pub fn read_lock_screen(&mut self) {
        self.lock_screen.installed = wsf_platform::lock_screen::installed();
    }

    /// Installs, updates or removes it through Windows' question for an
    /// administrator, on a thread of its own: the question waits for the user.
    pub fn change_lock_screen(&mut self, change: model::Change, cx: &mut Context<Store>) {
        if self.lock_screen.busy {
            return;
        }
        self.lock_screen.busy = true;
        self.lock_screen.error = None;
        in_background(
            cx,
            move || wsf_platform::lock_screen::change(change),
            |s, result: Result<(), String>, _| {
                s.lock_screen.busy = false;
                s.lock_screen.error = result.err();
                s.read_lock_screen();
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
                .map_err(no_program)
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
                let exe = wsf_update::running_exe().map_err(no_program)?;
                Ok(wsf_update::report(&https, &exe, wsf_update::PUBLIC_KEY))
            },
            |s, result: Result<_, String>, _| {
                s.updates.checking = false;
                match result {
                    Ok(report) => s.updates.report = Some(report),
                    Err(why) => {
                        let why = i18n::service(&why);
                        s.updates.error = Some(tr!("The check failed: {why}.", why));
                    }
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
                let this = Installed::this(kind, &home).map_err(no_program)?;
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
                    "{} {}",
                    i18n::service(&done.text),
                    tr!(
                        "The new version did not start ({why}): start it yourself",
                        why = i18n::service(&why)
                    )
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
        self.updates.error = Some(tr!("The update failed: {why}.", why = i18n::service(&why)));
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
                    self.waiting.clear();
                    self.volumes.clear();
                    self.placing = None;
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
                self.waiting.retain(|w| w.taken.is_none());
                self.volumes.retain(|(peer, source, volume, _)| {
                    model::listen_of(&snapshot, peer, *source).is_some_and(|l| l.volume != *volume)
                });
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
                    self.notice = Some(Notice::new(true, i18n::service(&why)));
                }
            }
            FromService::Reply { line, result } => {
                if let Some(waiting) = self.waiting.iter_mut().find(|w| w.line == line) {
                    waiting.taken = Some(Instant::now());
                }
                if result.is_err() {
                    self.waiting.retain(|w| w.line != line);
                    if line.starts_with("volume ") {
                        self.volumes.clear();
                    }
                }
                let placed = self.placing.take_if(|(placing, ..)| *placing == line);
                self.notice = match (result, placed) {
                    (Err(text), _) => Some(Notice::new(true, i18n::service(&text))),
                    (Ok(_), Some((_, back, text))) => Some(Notice {
                        undo: Some(back),
                        ..Notice::new(false, text)
                    }),
                    // An error stays until it is dismissed.
                    (Ok(text), _) if text.trim().is_empty() => {
                        self.notice.take().filter(|n| n.error)
                    }
                    (Ok(text), _) => Some(Notice::new(false, i18n::service(text.trim()))),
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
    let bounds = Bounds::centered(display, size(gpui::px(1100.), gpui::px(720.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Workstation Fabric".into()),
            ..Default::default()
        }),
        focus,
        show: true,
        display_id: display,
        window_min_size: Some(size(gpui::px(460.), gpui::px(420.))),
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

/// Stops the background service, then the app: Quit of the tray menu and of Settings, which is
/// the way out on a desktop that shows no tray icon.
pub fn quit(store: &Entity<Store>, cx: &mut App) {
    // Stopping midway could leave a half-replaced copy.
    if store.read(cx).updates.installing {
        store.update(cx, |s, cx| {
            s.notice = Some(Notice::new(true, i18n::text(model::QUIT_WHILE_INSTALLING)));
            cx.notify();
        });
        return open_main_window(store, cx);
    }
    store.read(cx).bridge.send(ToService::Quit);
    // The bridge answers with `Quit`; quit anyway if it cannot.
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_secs(3)).await;
        cx.update(|cx| cx.quit());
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
        prompt: Some(tr!("Send").into()),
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
    Guide,
    Diagnostics,
    Settings,
    /// Opened from Settings, so not in the sidebar.
    Appearance,
}

impl Page {
    /// The pages in the sidebar.
    pub const ALL: [Page; 10] = [
        Page::Devices,
        Page::Clipboard,
        Page::Arrangement,
        Page::Displays,
        Page::Sound,
        Page::KeyMaps,
        Page::Contexts,
        Page::Guide,
        Page::Diagnostics,
        Page::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Page::Devices => tr!("Devices"),
            Page::Clipboard => tr!("Clipboard"),
            Page::Arrangement => tr!("Arrangement"),
            Page::Displays => tr!("Displays"),
            Page::Sound => tr!("Sound and camera"),
            Page::KeyMaps => tr!("Key maps"),
            Page::Contexts => tr!("Contexts"),
            Page::Guide => tr!("Guide"),
            Page::Diagnostics => tr!("Diagnostics"),
            Page::Settings => tr!("Settings"),
            Page::Appearance => tr!("Appearance"),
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
            Page::Guide => "guide",
            Page::Diagnostics => "diagnostics",
            Page::Settings => "settings",
            Page::Appearance => "appearance",
        }
    }
}

/// For renders: how many topics the Guide page has.
pub const TOPICS: usize = guide::TOPICS.len();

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
    /// The key card asks whether to make a new identity.
    confirm_new_identity: bool,
    chooser: Option<Chooser>,
    events: LineFilter,
    /// Whether the bridge was asked to poll for display counters.
    polling: bool,
    bridge: Bridge,
    focus: FocusHandle,
    dialog_focus: FocusHandle,
    dialog: Option<Dialog>,
    /// What had the focus before the dialog opened.
    opener: Option<FocusHandle>,
    menu: Option<OpenMenu>,
    menu_focus: FocusHandle,
    /// The parts of pages that are unfolded, by their key.
    unfolded: HashSet<SharedString>,
    held: kit::Held,
    /// The color being edited on the Appearance page.
    color: Option<ColorEdit>,
    /// A slider that changes the size of what is under it, and its value until
    /// the pointer lets go.
    sizing: Option<(&'static str, f32)>,
    /// Whether the dark theme was drawn last.
    dark: bool,
    /// The fonts installed here.
    fonts: Rc<Vec<String>>,
    /// Where the page is scrolled to; the pages share one scrolling element.
    scroll: kit::Scroll,
    rail_scroll: kit::Scroll,
    banner_scroll: kit::Scroll,
    /// A new one for each dialog, which opens at its top.
    dialog_scroll: kit::Scroll,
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
    /// An open chooser of a context's card, with the context's ID.
    action_chooser: Option<(String, ActionChooser)>,
    /// What the Clipboard page lists: `Some(true)`, the files. `None` until it
    /// was chosen: the files if nothing was copied yet.
    list_files: Option<bool>,
    /// The open topic of the Guide page.
    topic: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

/// A dialog over the page. The pairing question of the service goes before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialog {
    /// Pair a device: the ones found, and accepting requests.
    Pair,
    /// Everything the device may do here.
    Access(DeviceId),
    Connection(DeviceId),
    Unpair(DeviceId),
    /// Show a display, with the choices in [`MainWindow::chooser`].
    Show,
    /// Why the device's microphone does not play here.
    Echo(DeviceId),
    RenameTheme,
    DeleteTheme,
}

impl Dialog {
    /// The device it is about, without which it closes.
    fn peer(self) -> Option<DeviceId> {
        match self {
            Dialog::Access(id) | Dialog::Connection(id) | Dialog::Unpair(id) | Dialog::Echo(id) => {
                Some(id)
            }
            _ => None,
        }
    }
}

/// The open color editor: its sliders, and why the color is not applied.
struct ColorEdit {
    role: ColorRole,
    hsv: [f32; 3],
    problem: Option<&'static str>,
}

/// What the one-line field is for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EditFor {
    /// A console line about a context.
    Line(NameFor),
    ThemeName,
    /// The hex digits of the color being edited.
    Color,
}

impl EditFor {
    /// Its label, its placeholder and the most characters it takes.
    fn field(&self) -> (&'static str, &'static str, usize) {
        match self {
            EditFor::Line(name_for) => name_for.field(),
            EditFor::ThemeName => (
                tr!("Name"),
                tr!("Theme name"),
                crate::appearance::MAX_THEME_NAME,
            ),
            EditFor::Color => (tr!("Color code"), "#rrggbb", 7),
        }
    }
}

/// The one-line field while it is open.
struct NameEdit {
    name_for: EditFor,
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
            cx.observe_window_appearance(window, |this, _, cx| {
                this.read_system(cx);
                cx.notify();
            }),
            cx.observe_window_activation(window, |this, _, cx| this.read_system(cx)),
            // What had the focus is gone, with its page or its dialog. Without
            // the focus in the window, Tab does nothing.
            cx.on_focus_lost(window, |this, window, cx| window.focus(&this.focus, cx)),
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
            confirm_new_identity: false,
            chooser: None,
            events: LineFilter::All,
            polling: false,
            bridge,
            focus,
            dialog_focus: cx.focus_handle(),
            dialog: None,
            opener: None,
            menu: None,
            menu_focus: cx.focus_handle(),
            unfolded: HashSet::new(),
            held: kit::Held::default(),
            color: None,
            sizing: None,
            dark: false,
            fonts: Rc::new(cx.text_system().all_font_names()),
            scroll: kit::Scroll::default(),
            rail_scroll: kit::Scroll::default(),
            banner_scroll: kit::Scroll::default(),
            dialog_scroll: kit::Scroll::default(),
            theme_override: None,
            shown_prompt: None,
            tick: None,
            name: None,
            name_focus: cx.focus_handle().tab_stop(true),
            focus_name: false,
            confirm_delete: None,
            action_chooser: None,
            list_files: None,
            topic: None,
            _subscriptions: subscriptions,
        };
        view.read_system(cx);
        view.store_changed(window, cx);
        view
    }

    /// Asks the OS about reduced motion and high contrast. It may answer later
    /// (the portal on Linux).
    fn read_system(&mut self, cx: &mut Context<Self>) {
        if !self.store.read(cx).follow_system {
            return;
        }
        let asked = cx
            .background_executor()
            .spawn(wsf_platform::accessibility());
        cx.spawn(async move |this, cx| {
            let system = asked.await;
            let _ = this.update(cx, |this, cx| {
                this.store.update(cx, |s, cx| {
                    if s.system != system {
                        s.system = system;
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    /// For renders: shows a page in a theme.
    pub fn show(&mut self, page: Page, dark: bool) {
        self.page = page;
        self.theme_override = Some(dark);
        self.dark = dark;
    }

    /// For renders: what the Clipboard page lists.
    pub fn list_files(&mut self, files: bool) {
        self.list_files = Some(files);
    }

    /// For renders: opens the card of the context with this ID.
    pub fn open_card(&mut self, context: &str) {
        self.unfolded.insert(format!("context-{context}").into());
    }

    /// For renders: opens "Switch a monitor's input…" of a context with a
    /// monitor and an input chosen.
    pub fn choose_input(&mut self, context: &str, monitor: &str, input: u16) {
        let chooser = ActionChooser::Input {
            monitor: Some(monitor.to_string()),
            input: Some(input),
        };
        self.action_chooser = Some((context.to_string(), chooser));
        self.open_card(context);
    }

    /// For renders: opens the Arguments field of "Open an app…" for
    /// `program` with `text` typed in it, focused.
    pub fn type_arguments(&mut self, context: &str, program: &str, text: &str) {
        let name_for = NameFor::Launch {
            id: context.to_string(),
            program: program.to_string(),
        };
        self.edit_text(EditFor::Line(name_for), text);
        self.open_card(context);
    }

    /// For renders: unfolds a part of a page.
    pub fn unfold(&mut self, key: &'static str) {
        self.unfolded.insert(key.into());
    }

    /// For renders: opens one of the dialogs of a device.
    pub fn open_for_render(&mut self, dialog: &str, peer: DeviceId) {
        self.dialog = match dialog {
            "pair" => Some(Dialog::Pair),
            "access" => Some(Dialog::Access(peer)),
            "connection" => Some(Dialog::Connection(peer)),
            "unpair" => Some(Dialog::Unpair(peer)),
            "echo" => Some(Dialog::Echo(peer)),
            "show" => {
                self.chooser = Some(Chooser {
                    peer: Some(peer),
                    monitor: 1,
                    what: ShowWhat::DEFAULT,
                });
                Some(Dialog::Show)
            }
            _ => None,
        };
    }

    /// For renders: opens the menu with this ID, its second entry marked.
    pub fn open_menu(&mut self, id: &str) {
        self.menu = Some(OpenMenu {
            id: id.to_string().into(),
            at: 1,
            opener: None,
            scroll: kit::Scroll::default(),
        });
    }

    /// For renders: opens the editor of the accent.
    pub fn edit_accent(&mut self, cx: &mut Context<Self>) {
        self.edit_color(ColorRole::Accent, cx);
    }

    /// Moves the focus into a new pairing dialog, and back when it closes.
    fn store_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.store.read(cx).prompt().map(|p| p.id);
        if prompt != self.shown_prompt {
            match (self.shown_prompt, prompt) {
                // It takes the place of an open dialog or of another question.
                (_, Some(_)) if self.dialog.take().is_some() => {}
                (Some(_), Some(_)) => {}
                (None, Some(_)) => self.keep_opener(window, cx),
                (_, None) => self.restore_opener(window, cx),
            }
            if prompt.is_some() {
                self.dialog_scroll = kit::Scroll::default();
                window.focus(&self.dialog_focus, cx);
            }
            self.shown_prompt = prompt;
        }
        // A dialog about a device goes with the device and with the service.
        let live = self.store.read(cx).live();
        let gone = |dialog: Dialog| match dialog {
            Dialog::RenameTheme | Dialog::DeleteTheme => false,
            _ => live.is_none_or(|s| {
                let peer = dialog.peer();
                peer.is_some_and(|id| !s.peers.iter().any(|p| p.peer.id == id))
            }),
        };
        if self.dialog.is_some_and(gone) {
            self.close_dialog(window, cx);
        }
        // The tray's "Save current setup…", once no pairing question is open.
        if self.store.read(cx).save_context && self.shown_prompt.is_none() {
            self.store.update(cx, |s, _| s.save_context = false);
            self.go(Page::Contexts, cx);
            self.open_name(NameFor::Save, "", cx);
            self.dialog = None;
        }
    }

    /// Opens a page at its top.
    fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        if page == Page::Guide && self.page == page {
            self.topic = None;
        }
        self.page = page;
        self.scroll.handle.set_offset(Point::default());
        self.menu = None;
        self.color = None;
        self.confirm_delete = None;
        self.name = None;
        self.action_chooser = None;
        cx.notify();
    }

    /// Opens the one-line field with `text` in it; the next render focuses
    /// it.
    fn open_name(&mut self, name_for: NameFor, text: &str, cx: &mut Context<Self>) {
        self.edit_text(EditFor::Line(name_for), text);
        self.confirm_delete = None;
        self.action_chooser = None;
        cx.notify();
    }

    fn edit_text(&mut self, name_for: EditFor, text: &str) {
        let (_, _, limit) = name_for.field();
        self.name = Some(NameEdit {
            name_for,
            text: NameText::with_limit(text, limit),
            error: None,
        });
        self.focus_name = true;
    }

    /// Remembers what has the focus, for when the dialog closes.
    fn keep_opener(&mut self, window: &Window, cx: &App) {
        self.opener = match self.menu.take() {
            Some(menu) => menu.opener,
            None => window.focused(cx),
        };
    }

    fn restore_opener(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = self.opener.take().unwrap_or_else(|| self.focus.clone());
        window.focus(&back, cx);
    }

    fn open_dialog(&mut self, dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) {
        // From one dialog to the next, the first opener stays the one.
        if self.dialog.is_none() {
            self.keep_opener(window, cx);
        }
        if self.color.take().is_some() {
            self.name = None;
        }
        self.dialog = Some(dialog);
        self.dialog_scroll = kit::Scroll::default();
        window.focus(&self.dialog_focus, cx);
        cx.notify();
    }

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.dialog.take(), Some(Dialog::RenameTheme)) {
            self.name = None;
        }
        self.chooser = None;
        self.restore_opener(window, cx);
        cx.notify();
    }

    /// Changes the appearance, draws every window with it and, unless a slider
    /// is still moving, saves it.
    fn change_look(
        &mut self,
        keep: bool,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Appearance),
    ) {
        self.store.update(cx, |s, cx| {
            change(&mut s.appearance);
            if keep {
                s.save_appearance();
            }
            cx.notify();
        });
        cx.notify();
    }

    /// Whether the dark theme shows in this window.
    fn is_dark(&self, window: &Window, cx: &App) -> bool {
        let system = is_dark(window.appearance());
        self.theme_override
            .unwrap_or_else(|| self.store.read(cx).appearance.is_dark(system))
    }

    fn close_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog == Some(Dialog::RenameTheme) {
            return self.close_dialog(window, cx);
        }
        self.name = None;
        self.color = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Sends the save or rename, or says why the name is refused.
    fn submit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.name.as_ref().map(|n| n.name_for.clone()) {
            Some(EditFor::ThemeName) => return self.rename_theme(window, cx),
            // Applied while it is typed.
            Some(EditFor::Color) | None => return,
            Some(EditFor::Line(_)) => {}
        }
        let can_send = self.store.read(cx).live().is_some_and(|s| !s.context_busy);
        let Some(edit) = self.name.as_mut().filter(|_| can_send) else {
            return;
        };
        let EditFor::Line(name_for) = &edit.name_for else {
            return;
        };
        match model::name_command(name_for, &edit.text.text) {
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
        self.apply_typed_color(cx);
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
            prompt: Some(tr!("Choose").into()),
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
            prompt: Some(tr!("Choose").into()),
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
                    this.store.update(cx, |s, _| s.settle(Instant::now()));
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
        page || store.message_fades(Instant::now()) || store.is_settling()
    }

    /// Asks the bridge for a snapshot every second while the Displays or the
    /// "Sound and camera" page shows counters of a running stream, or for a while after a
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
        }
        self.selected
    }

    /// Opens the chooser for `peer` if it is online, else the first online
    /// device.
    fn open_chooser(
        &mut self,
        peer: Option<DeviceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        self.open_dialog(Dialog::Show, window, cx);
    }

    fn edit_chooser(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Chooser)) {
        if let Some(chooser) = self.chooser.as_mut() {
            edit(chooser);
        }
        cx.notify();
    }
}

/// A click handler that runs a console line.
fn on_run(
    store: &Entity<Store>,
    command: Command,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    let store = store.clone();
    move |_, _, cx| {
        store.update(cx, |s, cx| {
            s.run(&command);
            cx.notify();
        })
    }
}

/// The buttons of something that an administrator installs, updates or
/// removes. `change` does it.
fn install_buttons(
    ui: &kit::Ui,
    id: &str,
    row: &model::InstallRow,
    change: fn(&mut Store, model::Change, &mut Context<Store>),
    cx: &Context<MainWindow>,
) -> Vec<gpui::Stateful<gpui::Div>> {
    use kit::{Kind, eid};
    let button = |&(what, enabled): &(model::Change, bool)| {
        let (label, kind) = match what {
            model::Change::Install => (tr!("Install"), Kind::Primary),
            model::Change::Update => (tr!("Update"), Kind::Normal),
            model::Change::Remove => (tr!("Remove"), Kind::Danger),
        };
        let button = ui.button(eid(format!("{id}-{what:?}")), label, kind);
        match enabled {
            false => ui.off(button, tr!("Waiting for the administrator prompt")),
            true => button.on_click(cx.listener(move |this, _, _, cx| {
                this.store.update(cx, |s, cx| {
                    change(s, what, cx);
                    cx.notify();
                });
            })),
        }
    };
    row.actions.iter().map(button).collect()
}

/// An error of the platform in the words of the app's language.
fn said(e: impl ToString) -> String {
    i18n::service(&e.to_string())
}

fn no_program(e: impl ToString) -> String {
    tr!("cannot find this program: {why}", why = said(e))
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

#[cfg(test)]
mod tests {
    use gpui::{
        Modifiers, MouseButton, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point,
    };

    use super::*;
    use gpui::px;

    /// The pages share one scrolling element, so its position must not carry over to another page.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "GPUI records element bounds only in debug builds"
    )]
    fn a_page_opens_at_its_top_and_keeps_its_place_while_it_refreshes(cx: &mut TestAppContext) {
        let store = cx.new(|_| Store::new(Bridge::detached(), None, true));
        // So low that every page is taller than the window, even without a service.
        let window = cx.open_window(size(gpui::px(900.), px(100.)), |window, cx| {
            MainWindow::new(store.clone(), window, cx)
        });
        let view = window.root(cx).unwrap();
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let top =
            |cx: &mut VisualTestContext| view.read_with(cx, |v, _| -v.scroll.handle.offset().y);

        cx.simulate_event(ScrollEvent {
            position: point(px(500.), px(50.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-20.))),
            ..Default::default()
        });
        assert_eq!(top(cx), px(20.));
        store.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(top(cx), px(20.));

        // As if the window were high enough to click in the sidebar.
        cx.simulate_resize(size(px(900.), px(400.)));
        cx.run_until_parked();
        let clipboard = cx.debug_bounds("rail-clipboard").unwrap().center();
        cx.simulate_click(clipboard, Modifiers::none());
        cx.simulate_resize(size(px(900.), px(100.)));
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.page.title(), Page::Clipboard.title());
            // This page could have kept the old position.
            assert!(v.scroll.handle.max_offset().y >= px(20.));
        });
        assert_eq!(top(cx), px(0.));
    }

    /// The bar of a page that does not fit moves it, until the pointer lets go.
    #[gpui::test]
    fn the_bar_at_the_right_edge_scrolls_the_page(cx: &mut TestAppContext) {
        let store = cx.new(|_| Store::new(Bridge::detached(), None, true));
        let window = cx.open_window(size(px(900.), px(300.)), |window, cx| {
            MainWindow::new(store.clone(), window, cx)
        });
        let view = window.root(cx).unwrap();
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let place = |cx: &mut VisualTestContext| {
            view.read_with(cx, |v, _| {
                let handle = &v.scroll.handle;
                (-handle.offset().y, handle.max_offset().y)
            })
        };
        let (none, left) = (Modifiers::none(), MouseButton::Left);
        let (top, most) = place(cx);
        assert!(top == px(0.) && most > px(20.), "{most:?} does not fit");

        // The thumb is at the top. Held there and not moved, nothing scrolls.
        cx.simulate_mouse_down(point(px(894.), px(20.)), left, none);
        assert_eq!(place(cx).0, px(0.));
        cx.simulate_mouse_move(point(px(894.), px(22.)), left, none);
        let (some, _) = place(cx);
        assert!(some > px(0.) && some < most);
        // Past both ends, and beside the bar.
        cx.simulate_mouse_move(point(px(600.), px(900.)), left, none);
        assert_eq!(place(cx).0, most);
        cx.simulate_mouse_move(point(px(600.), px(-900.)), left, none);
        assert_eq!(place(cx).0, px(0.));
        cx.simulate_mouse_up(point(px(600.), px(-900.)), left, none);
        cx.simulate_mouse_move(point(px(894.), px(200.)), None, none);
        assert_eq!(place(cx).0, px(0.));

        // A click under the thumb goes there.
        cx.simulate_click(point(px(894.), px(295.)), none);
        assert_eq!(place(cx).0, most);
    }

    /// The message about a sent file must never outlive the file: not the text
    /// of the service's reply, and not a result that went well.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "GPUI records element bounds only in debug builds"
    )]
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
        let window = cx.open_window(size(gpui::px(900.), gpui::px(600.)), |window, cx| {
            MainWindow::new(store.clone(), window, cx)
        });
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let button = cx.debug_bounds("sent-1-close").unwrap();
        cx.simulate_click(button.center(), Modifiers::none());
        store.read_with(cx, |s, _| assert_eq!(texts(s, Page::Devices, 9).len(), 0));
    }

    /// A page uses the whole window beside the sidebar and never runs past it, in
    /// a maximized window, in the smallest one and with the largest zoom. The
    /// drawing of the monitors computes its own width in pixels: it must end
    /// where the page ends.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "GPUI records element bounds only in debug builds"
    )]
    fn a_page_is_as_wide_as_the_window_and_its_drawing_as_wide_as_the_page(
        cx: &mut TestAppContext,
    ) {
        for (width, zoom) in [(2560., 100), (900., 100), (460., 100), (460., 125)] {
            let store = cx.new(|_| {
                let mut store = Store::new(Bridge::detached(), None, true);
                store.appearance.layout.zoom = zoom;
                let snapshot = crate::model::tests::snapshot(Vec::new());
                store.apply(FromService::Snapshot(Box::new(snapshot)));
                store
            });
            let window = cx.open_window(size(gpui::px(width), px(720.)), |window, cx| {
                let mut view = MainWindow::new(store, window, cx);
                view.show(Page::Arrangement, true);
                view
            });
            let cx = &mut VisualTestContext::from_window(window.into(), cx);
            cx.run_until_parked();
            let page = cx.debug_bounds("page").unwrap();
            let canvas = cx.debug_bounds("canvas").unwrap();
            assert_eq!((canvas.left(), canvas.right()), (page.left(), page.right()));
            let margin = gpui::px(width) - page.right();
            assert!(
                margin > px(0.) && margin <= px(40.),
                "{margin:?} at {width}"
            );
            assert!(page.left() <= gpui::px(width) * 0.3);
        }
    }

    /// A window over a service with these devices, and what it sends.
    fn connected(
        cx: &mut TestAppContext,
        peers: Vec<wsf_core::control::PeerInfo>,
        page: Page,
    ) -> (
        Entity<Store>,
        Entity<MainWindow>,
        async_channel::Receiver<ToService>,
        &mut VisualTestContext,
    ) {
        let (bridge, sent) = Bridge::recorded();
        let store = cx.new(|_| {
            let mut store = Store::new(bridge, None, true);
            let snapshot = crate::model::tests::snapshot(peers);
            store.apply(FromService::Snapshot(Box::new(snapshot)));
            store.apply(FromService::State(ServiceState::Connected));
            store
        });
        cx.update(bind_keys);
        let window = cx.open_window(size(px(1100.), px(900.)), |window, cx| {
            let mut view = MainWindow::new(store.clone(), window, cx);
            view.show(page, true);
            view
        });
        let view = window.root(cx).unwrap();
        let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
        cx.run_until_parked();
        (store, view, sent, cx)
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    }

    /// The console lines sent since the last call.
    fn lines(sent: &async_channel::Receiver<ToService>) -> Vec<String> {
        std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|msg| match msg {
                ToService::Run(line) => Some(line),
                _ => None,
            })
            .collect()
    }

    /// The guide is followed on other pages: coming back must show the same
    /// topic, and one more click all of them.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "GPUI records element bounds only in debug builds"
    )]
    fn a_guide_topic_stays_open_while_one_follows_it(cx: &mut TestAppContext) {
        let mac = crate::model::tests::online_mac();
        let (_, view, _, cx) = connected(cx, vec![mac], Page::Devices);
        let page = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.page.title());
        click(cx, "rail-guide");
        click(cx, "topic-4");
        click(cx, "step-0-open");
        assert_eq!(page(cx), "Sound and camera");
        click(cx, "rail-guide");
        assert!(cx.debug_bounds("step-0-open").is_some());
        click(cx, "guide-back");
        assert!(cx.debug_bounds("step-0-open").is_none());
        click(cx, "topic-0");
        click(cx, "rail-guide");
        assert!(cx.debug_bounds("topic-0").is_some());
    }

    /// Access must never look changed before the service changed it: the switch
    /// waits, takes no second click, and shows what the snapshot says.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "GPUI records element bounds only in debug builds"
    )]
    fn a_permission_waits_for_the_service(cx: &mut TestAppContext) {
        let mac = crate::model::tests::online_mac();
        let id = mac.peer.id;
        let (store, _, sent, cx) = connected(cx, vec![mac], Page::Devices);
        let allow = Command::Allow {
            peer: id,
            what: wsf_core::Capability::Control,
            on: true,
        };
        let state = |cx: &mut VisualTestContext| {
            store.read_with(cx, |s, _| {
                let on = s.snapshot.as_ref().unwrap().peers[0].peer.allow_control;
                (on, s.is_waiting(&allow))
            })
        };
        click(cx, "allow-0");
        click(cx, "allow-0");
        assert_eq!(lines(&sent), [allow.line()], "one change, one line");
        assert_eq!(state(cx), (false, true));

        // Refused: back to what was, with the reason.
        let reply = |result| FromService::Reply {
            line: allow.line(),
            result,
        };
        store.update(cx, |s, _| s.apply(reply(Err("no such device".into()))));
        assert_eq!(state(cx), (false, false));
        store.read_with(cx, |s, _| assert!(s.notice.as_ref().unwrap().error));

        // Taken: the snapshot shows it, and only that ends the wait.
        store.update(cx, |s, cx| {
            s.notice = None;
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, "allow-0");
        store.update(cx, |s, _| s.apply(reply(Ok(String::new()))));
        assert_eq!(state(cx), (false, true));
        store.update(cx, |s, _| {
            let mut snapshot = s.snapshot.clone().unwrap();
            snapshot.peers[0].peer.allow_control = true;
            s.apply(FromService::Snapshot(Box::new(snapshot)));
        });
        assert!(state(cx).0);
        let undo = Command::Allow {
            peer: id,
            what: wsf_core::Capability::Control,
            on: false,
        };
        store.read_with(cx, |s, _| assert!(!s.is_waiting(&undo)));
    }

    /// A desktop without a tray icon has no other way to stop the app, also when no service runs.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "GPUI records element bounds only in debug builds"
    )]
    fn settings_can_quit_without_a_service(cx: &mut TestAppContext) {
        let (bridge, sent) = Bridge::recorded();
        let store = cx.new(|_| Store::new(bridge, None, true));
        let window = cx.open_window(size(px(1100.), px(2000.)), |window, cx| {
            let mut view = MainWindow::new(store.clone(), window, cx);
            view.show(Page::Settings, true);
            view
        });
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        click(cx, "quit");
        assert_eq!(sent.try_recv(), Ok(ToService::Quit));
    }

    /// Tab stays inside an open dialog, Escape closes it, and the focus goes
    /// back to the button that opened it.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "GPUI records element bounds only in debug builds"
    )]
    fn a_dialog_keeps_the_focus_and_gives_it_back(cx: &mut TestAppContext) {
        let mac = crate::model::tests::online_mac();
        let (store, view, _, cx) = connected(cx, vec![mac], Page::Devices);
        click(cx, "all-permissions");
        let opener = view
            .read_with(cx, |v, _| v.opener.clone())
            .expect("the button");
        let inside = |cx: &mut VisualTestContext| {
            let dialog = view.read_with(cx, |v, _| v.dialog_focus.clone());
            cx.update(|window, cx| dialog.contains_focused(window, cx))
        };
        assert!(inside(cx));
        for _ in 0..12 {
            cx.simulate_keystrokes("tab");
            assert!(inside(cx), "Tab left the dialog");
        }
        cx.simulate_keystrokes("shift-tab shift-tab");
        assert!(inside(cx));
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| assert!(v.dialog.is_none()));
        cx.update(|window, _| assert!(opener.is_focused(window)));

        // Without the service there is nothing in it to use.
        click(cx, "all-permissions");
        store.update(cx, |s, cx| {
            s.apply(FromService::State(ServiceState::Stopped("gone".into())));
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.dialog.is_none()));
        // Its button went as well: the focus is back in the window, and Tab
        // finds the next control.
        cx.simulate_keystrokes("tab");
        let root = view.read_with(cx, |v, _| v.focus.clone());
        cx.update(|window, cx| {
            assert!(root.contains_focused(window, cx) && !root.is_focused(window));
        });
    }

    /// One click on the volume sets it, the keys change it in steps, and a
    /// refusal shows the real one again.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "GPUI records element bounds only in debug builds"
    )]
    fn the_volume_follows_the_hand_and_then_the_service(cx: &mut TestAppContext) {
        use wsf_core::control::AudioInfo;
        let mac = crate::model::tests::online_mac();
        let id = mac.peer.id;
        let (store, _, sent, cx) = connected(cx, vec![mac], Page::Sound);
        store.update(cx, |s, cx| {
            let mut snapshot = s.snapshot.clone().unwrap();
            snapshot.running.audio = true;
            snapshot.audio = vec![AudioInfo {
                role: wsf_core::AudioRole::Listener,
                peer: id,
                source: AudioSource::System,
                state: "running".into(),
                config: None,
                volume: 70,
                muted: false,
                to: Default::default(),
                stats: Vec::new(),
            }];
            s.apply(FromService::Snapshot(Box::new(snapshot)));
            cx.notify();
        });
        cx.run_until_parked();
        let shown = |cx: &mut VisualTestContext| {
            store.read_with(cx, |s, _| {
                let known = s.snapshot.as_ref().unwrap().audio[0].volume;
                s.volume(id, AudioSource::System, known)
            })
        };
        let line = |volume: u8| format!("volume {id} audio {volume}");

        let slider = format!("slider-sound-{id}-audio-volume");
        let track = cx.debug_bounds(slider.leak()).unwrap();
        let at = point(track.left() + track.size.width * 0.2, track.center().y);
        cx.simulate_click(at, Modifiers::none());
        assert_eq!(lines(&sent), [line(20)]);
        assert_eq!(shown(cx), 20);
        // Held, it follows the pointer in steps of 5, also below the slider.
        let along = |part: f32| {
            point(
                track.left() + track.size.width * part,
                track.bottom() + px(40.),
            )
        };
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(along(0.5), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(along(0.501), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(along(0.5), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(along(0.9), None, Modifiers::none());
        assert_eq!(lines(&sent), [line(50)]);
        // The slider has the focus now: the arrow keys, then Shift for one.
        cx.simulate_keystrokes("right shift-right end");
        assert_eq!(lines(&sent), [line(55), line(56), line(100)]);
        // The refusal of one line ends what the slider showed ahead.
        store.update(cx, |s, _| {
            s.apply(FromService::Reply {
                line: line(100),
                result: Err("not listening".into()),
            })
        });
        assert_eq!(shown(cx), 70);
    }

    /// A placement can be taken back, but only once the service did it.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "GPUI records element bounds only in debug builds"
    )]
    fn a_placement_offers_the_way_back(cx: &mut TestAppContext) {
        let mut mac = crate::model::tests::online_mac();
        mac.placement = Some(wsf_core::kvm::Side::Left);
        let id = mac.peer.id;
        let (store, _, sent, cx) = connected(cx, vec![mac], Page::Arrangement);
        click(cx, "place-1-Mac");
        let place = format!("place {id} right");
        assert_eq!(lines(&sent), std::slice::from_ref(&place));
        assert!(cx.debug_bounds("undo").is_none(), "nothing happened yet");
        store.update(cx, |s, cx| {
            s.apply(FromService::Reply {
                line: place,
                result: Ok(String::new()),
            });
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, "undo");
        assert_eq!(lines(&sent), [format!("place {id} left")]);
    }

    /// A theme picked in the window is there after a restart, and a color that
    /// hides the text is not applied.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "GPUI records element bounds only in debug builds"
    )]
    fn the_appearance_is_kept_and_stays_readable(cx: &mut TestAppContext) {
        let home = std::env::temp_dir().join(format!("wsf-look-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let mac = crate::model::tests::online_mac();
        let (store, view, _, cx) = connected(cx, vec![mac], Page::Appearance);
        store.update(cx, |s, _| s.load_appearance(&home));
        click(cx, "theme-dracula");
        let saved = || Appearance::load(&home).look.theme(true);
        assert_eq!(saved().name, "Dracula");

        click(cx, "color-Text");
        let type_color = |cx: &mut VisualTestContext, code: &str| {
            view.update_in(cx, |v, window, cx| {
                v.edit_name(window, cx, |t| {
                    let all = 0..t.len_utf16();
                    t.replace(Some(all), code, false)
                })
            });
            cx.run_until_parked();
        };
        // The color of the background.
        type_color(cx, "#282a36");
        view.read_with(cx, |v, _| {
            assert!(v.color.as_ref().unwrap().problem.is_some());
        });
        assert_eq!(saved().name, "Dracula", "nothing changed");
        type_color(cx, "#ffffff");
        let own = saved();
        assert_eq!(own.name, "Dracula copy");
        assert_eq!(own.color(ColorRole::Text), [0xff; 3]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// Another language shows at once in the whole window, is there after a restart,
    /// and stays when the appearance goes back to its defaults.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "GPUI records element bounds only in debug builds"
    )]
    fn a_picked_language_shows_at_once_and_is_kept(cx: &mut TestAppContext) {
        let home = std::env::temp_dir().join(format!("wsf-language-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let mac = crate::model::tests::online_mac();
        let (store, _, _, cx) = connected(cx, vec![mac], Page::Settings);
        store.update(cx, |s, _| s.load_appearance(&home));
        assert_eq!(Page::Settings.title(), "Settings");
        // The system's, English, Portuguese.
        click(cx, "menu-language");
        cx.simulate_keystrokes("down down enter");
        assert_eq!(Page::Settings.title(), "Configurações");
        store.update(cx, |s, _| s.appearance.restore());
        store.read_with(cx, |s, _| {
            assert_eq!(s.appearance.language, Some(Language::Portuguese));
        });

        i18n::set(None);
        Appearance::load(&home);
        assert_eq!(i18n::language(), Language::Portuguese);
        // What the service reads for its notifications.
        assert_eq!(Language::picked(&home), Some(Language::Portuguese));
        i18n::set(None);
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// A menu works without a mouse, gives the focus back, and its button closes
    /// it instead of opening it again.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "GPUI records element bounds only in debug builds"
    )]
    fn a_menu_takes_the_arrow_keys_and_closes_from_its_button(cx: &mut TestAppContext) {
        let mac = crate::model::tests::online_mac();
        let (store, view, sent, cx) = connected(cx, vec![mac], Page::Contexts);
        let id = "3f9a0c27d1e84b6a9c5d2e1f0a7b8c6d";
        store.update(cx, |s, cx| {
            let mut snapshot = s.snapshot.clone().unwrap();
            snapshot.contexts = vec![wsf_core::control::ContextInfo {
                id: id.into(),
                name: "Work".into(),
                devices: Vec::new(),
                active: true,
                matches: true,
                items: Vec::new(),
                clipboard_off: Vec::new(),
                saved_at: 0,
                actions: Vec::new(),
                quiet: false,
            }];
            s.apply(FromService::Snapshot(Box::new(snapshot)));
            cx.notify();
        });
        cx.run_until_parked();
        let open = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.menu.is_some());
        let more = "menu-context-3f9a0c27d1e84b6a9c5d2e1f0a7b8c6d-more";
        click(cx, more);
        assert!(open(cx));
        click(cx, more);
        assert!(!open(cx));

        // Another device switches the context meanwhile, and the order changes:
        // the open menu stays that of the same context.
        click(cx, more);
        store.update(cx, |s, cx| {
            let mut snapshot = s.snapshot.clone().unwrap();
            let mut other = snapshot.contexts[0].clone();
            other.id = "a41c6e0b93f25d7880e1c4b2f6d93a05".into();
            other.name = "Gaming".into();
            snapshot.contexts[0].active = false;
            snapshot.contexts.push(other);
            s.apply(FromService::Snapshot(Box::new(snapshot)));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(open(cx));
        // Up from the first entry goes to the last, and down back again.
        cx.simulate_keystrokes("up down enter");
        assert!(!open(cx));
        assert_eq!(lines(&sent), [format!("context update {id}")]);

        click(cx, more);
        cx.simulate_keystrokes("escape");
        assert!(!open(cx));
        assert!(lines(&sent).is_empty());
    }
}
