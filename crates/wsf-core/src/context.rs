//! Workstation contexts without I/O on the network: the context ID, this
//! device's parts in `contexts.json`, the difference between two setups, the
//! reports and the plain-word descriptions of their items. The node side is in
//! `node/context.rs`.
//!
//! A context is a named setup across devices. Each device keeps only its own
//! part, under an ID that all devices of the context share. A peer never sends
//! a part: it sends an ID, a name and an operation.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::audio::AudioSource;
use crate::desktop::Area;
use crate::keymap::KeyMap;
use crate::kvm::{AudioListen, Placement, Setup, ViewAssignment};
use crate::protocol::{ScreenInfo, clean};
use crate::video::DisplayTarget;
use crate::{DeviceId, Error, Result, read_json, write_json};

/// Contexts per device.
pub const MAX_CONTEXTS: usize = 32;
/// Devices per context.
pub const MAX_CONTEXT_DEVICES: usize = 16;
/// Longest context name, in characters.
pub const MAX_CONTEXT_NAME: usize = 40;
/// Items kept from a peer's reply.
pub const MAX_REPORT_ITEMS: usize = 64;
/// Longest item and error kept from a peer's reply, in characters.
pub const MAX_ITEM_CHARS: usize = 160;
pub const MAX_ERROR_CHARS: usize = 200;
/// The same in UTF-8 bytes.
pub const MAX_ITEM_BYTES: usize = 320;
pub const MAX_ERROR_BYTES: usize = 400;
/// Text kept from one reply in all, in bytes.
pub const MAX_REPLY_BYTES: usize = 8192;
/// Shortest ID prefix accepted in commands.
pub const MIN_CONTEXT_PREFIX: usize = 4;

/// 16 random bytes, made by the device that saves a context first. Text form:
/// 32 lowercase hex digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContextId(pub [u8; 16]);

impl ContextId {
    /// The first 8 hex digits.
    pub fn short(&self) -> String {
        self.to_string()[..8].to_string()
    }
}

impl fmt::Display for ContextId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for ContextId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ContextId({})", self.short())
    }
}

impl FromStr for ContextId {
    type Err = Error;

    fn from_str(s: &str) -> Result<ContextId> {
        let invalid = || Error::Config(format!("invalid context ID {s:?}"));
        if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let mut id = [0; 16];
        for (i, byte) in id.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| invalid())?;
        }
        Ok(ContextId(id))
    }
}

impl Serialize for ContextId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ContextId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// This device's part of a context.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Context {
    pub id: ContextId,
    pub name: String,
    /// The other devices of the context; never this device.
    #[serde(default)]
    pub devices: Vec<DeviceId>,
    /// What switching sets here: what `layout.json` holds.
    pub setup: Setup,
    /// Peers the clipboard is not shared with while this context is active.
    /// Set only on this device.
    #[serde(default)]
    pub clipboard_off: Vec<DeviceId>,
    /// Seconds since the Unix epoch.
    #[serde(default)]
    pub saved_at: u64,
    /// What switching runs here after the setup, in order. Set only on this
    /// device; kinds that a later version adds are dropped when read.
    #[serde(default, deserialize_with = "known_actions")]
    pub actions: Vec<Action>,
    /// Hold this device's notifications while it is active and a peer
    /// controls this device. Set only on this device.
    #[serde(default)]
    pub quiet: bool,
}

impl Context {
    /// Whether it holds settings that only this device sets, which a peer's
    /// delete must not remove.
    pub fn has_own_settings(&self) -> bool {
        !self.clipboard_off.is_empty() || !self.actions.is_empty() || self.quiet
    }

    pub fn names(&self, device: DeviceId) -> bool {
        self.devices.contains(&device)
    }
}

/// Actions per context.
pub const MAX_ACTIONS: usize = 16;
/// Longest program path or argument, in characters.
pub const MAX_ACTION_TEXT: usize = 1024;
/// Arguments per launch.
pub const MAX_ARGS: usize = 32;

/// A local action of a context: typed, run only on this device, never with a
/// shell (D62).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// Starts a program unless it runs already.
    Launch { program: String, args: Vec<String> },
    /// Moves a program's windows to an area of a local screen.
    Place {
        program: String,
        monitor: ScreenInfo,
        area: Area,
    },
    /// Switches a monitor's input over DDC/CI (D63). `monitor` is its key,
    /// `name` how it was shown when the action was made.
    MonitorInput {
        monitor: String,
        name: String,
        input: u16,
    },
}

impl Action {
    /// What it does without its details, for a peer's report.
    pub fn generic(&self) -> &'static str {
        match self {
            Action::Launch { .. } => "open a program",
            Action::Place { .. } => "place a program's windows",
            Action::MonitorInput { .. } => "switch a monitor's input",
        }
    }

    /// An absolute program path and short texts without control characters,
    /// a valid screen, an input value from 1 to 255.
    pub fn validate(&self) -> Result<()> {
        let bad = |what: String| Err(Error::Config(what));
        let text_ok =
            |t: &str| t.chars().count() <= MAX_ACTION_TEXT && !t.chars().any(char::is_control);
        let program_ok = |p: &str| text_ok(p) && Path::new(p).is_absolute();
        match self {
            Action::Launch { program, .. } | Action::Place { program, .. }
                if !program_ok(program) =>
            {
                bad(format!("{program:?} is not the full path of a program"))
            }
            Action::Launch { program, .. } if is_batch(program) => bad(
                "a .bat or .cmd file runs through cmd.exe, a shell, so it cannot be an action"
                    .into(),
            ),
            Action::Launch { args, .. } if args.len() > MAX_ARGS => {
                bad(format!("at most {MAX_ARGS} arguments"))
            }
            Action::Launch { args, .. } if !args.iter().all(|a| text_ok(a)) => {
                bad("an argument is too long or holds a control character".into())
            }
            Action::Place { monitor, .. } if !monitor.is_valid() => {
                bad("not a valid screen".into())
            }
            Action::MonitorInput { monitor, name, .. }
                if monitor.is_empty() || !text_ok(monitor) || !text_ok(name) =>
            {
                bad("not a valid monitor".into())
            }
            Action::MonitorInput { input, .. } if !(1..=0xFF).contains(input) => {
                bad(format!("input {input} is not between 1 and 255"))
            }
            _ => Ok(()),
        }
    }
}

/// Windows runs `.bat` and `.cmd` files through `cmd.exe` even without a shell,
/// and ignores dots and spaces at the end of a file name.
fn is_batch(program: &str) -> bool {
    let name = Path::new(program).file_name().and_then(|n| n.to_str());
    let name = name.unwrap_or_default().trim_end_matches(['.', ' ']);
    let extension = name.rsplit_once('.').map(|(_, e)| e);
    extension.is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"))
}

/// `"C:\Program Files\App\app.exe"` in double quotes when it holds a space.
fn quoted(text: &str) -> String {
    match text.contains(char::is_whitespace) || text.is_empty() {
        true => format!("\"{text}\""),
        false => text.to_string(),
    }
}

/// As the console's commands take it, so it reads the same.
impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Action::Launch { program, args } => {
                write!(f, "open {}", quoted(program))?;
                args.iter().try_for_each(|a| write!(f, " {}", quoted(a)))
            }
            Action::Place {
                program,
                monitor,
                area,
            } => write!(
                f,
                "place {} on {}, {area}",
                quoted(program),
                describe_monitor(monitor)
            ),
            Action::MonitorInput { name, input, .. } => {
                write!(f, "switch {name} to {}", crate::ddc::input_name(*input))
            }
        }
    }
}

/// Reads the actions of a file, dropping those of kinds this version does
/// not know.
fn known_actions<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<Action>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Read {
        Known(Action),
        Other(serde::de::IgnoredAny),
    }
    let read = Vec::<Read>::deserialize(d)?;
    let known = read.into_iter().filter_map(|r| match r {
        Read::Known(action) => Some(action),
        Read::Other(_) => None,
    });
    Ok(known.collect())
}

/// What an operation on a context did, for reports and events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextAction {
    Save,
    Update,
    Switch,
    Rename,
    Delete,
}

impl fmt::Display for ContextAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ContextAction::Save => "save",
            ContextAction::Update => "update",
            ContextAction::Switch => "switch",
            ContextAction::Rename => "rename",
            ContextAction::Delete => "delete",
        })
    }
}

/// One item of a device's part, as done or failed. On the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemReport {
    /// What was set, in plain words.
    pub item: String,
    /// Why it was not.
    pub error: Option<String>,
}

/// A peer's items made safe to show: at most [`MAX_REPORT_ITEMS`], control
/// characters removed, each text capped by characters and by bytes, and at
/// most [`MAX_REPLY_BYTES`] of text in all. Items past that are dropped and
/// one last item says how many, and how many of them failed, so that
/// [`counts`] stays exact.
pub fn sanitize_items(items: Vec<ItemReport>) -> Vec<ItemReport> {
    let (mut kept, mut dropped, mut bytes) = (Vec::new(), Vec::new(), 0);
    for i in items {
        let i = ItemReport {
            item: capped(&i.item, MAX_ITEM_CHARS, MAX_ITEM_BYTES),
            error: (i.error).map(|e| capped(&e, MAX_ERROR_CHARS, MAX_ERROR_BYTES)),
        };
        let size = i.item.len() + i.error.as_ref().map_or(0, String::len);
        if dropped.is_empty() && kept.len() < MAX_REPORT_ITEMS && bytes + size <= MAX_REPLY_BYTES {
            bytes += size;
            kept.push(i);
        } else {
            dropped.push(i);
        }
    }
    if !dropped.is_empty() {
        if kept.len() == MAX_REPORT_ITEMS {
            dropped.extend(kept.pop());
        }
        let (changed, failed) = counts(&dropped);
        kept.push(ItemReport {
            item: format!("{} more items not shown", changed + failed),
            error: (failed > 0).then(|| format!("{failed} of them failed")),
        });
    }
    kept
}

/// The counts a note of [`sanitize_items`] stands for: all, and failed.
fn note_counts(i: &ItemReport) -> Option<(usize, usize)> {
    let all: usize = i.item.strip_suffix(" more items not shown")?.parse().ok()?;
    let failed = match &i.error {
        None => 0,
        Some(e) => e.strip_suffix(" of them failed")?.parse().ok()?,
    };
    (failed <= all).then_some((all, failed))
}

/// [`clean`], then cut to at most `bytes` at a character boundary.
fn capped(text: &str, chars: usize, bytes: usize) -> String {
    let mut text = clean(text, chars);
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

/// A context name typed on this device: cleaned, capped, not empty.
pub fn local_name(text: &str) -> Result<String> {
    let name = clean(text, MAX_CONTEXT_NAME);
    if name.is_empty() {
        return Err(Error::Config("a context needs a name".into()));
    }
    Ok(name)
}

/// A context name from a peer or a file: cleaned, capped, `Unnamed` if empty.
pub fn peer_name(text: &str) -> String {
    let name = clean(text, MAX_CONTEXT_NAME);
    if name.is_empty() {
        "Unnamed".into()
    } else {
        name
    }
}

/// What one device did for an operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceOutcome {
    Done { items: Vec<ItemReport> },
    NotAllowed,
    Unknown,
    TooMany,
    NotConnected,
    OlderVersion,
    TimedOut,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceReport {
    pub device: DeviceId,
    pub name: String,
    pub outcome: DeviceOutcome,
}

/// The result of an operation started on this device. The first entry is this
/// device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextReport {
    pub id: ContextId,
    pub name: String,
    pub op: ContextAction,
    pub devices: Vec<DeviceReport>,
}

/// One item of this device's part, and for the active context the live state
/// of a display or sound it shows or plays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextItem {
    pub text: String,
    pub state: Option<String>,
    /// `Placement` from a service that predates it.
    #[serde(default)]
    pub kind: ItemKind,
}

/// What an item of a context sets or does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    #[default]
    Placement,
    KeyMap,
    Display,
    Sound,
    Launch,
    Place,
    MonitorInput,
}

impl From<&Action> for ItemKind {
    fn from(action: &Action) -> ItemKind {
        match action {
            Action::Launch { .. } => ItemKind::Launch,
            Action::Place { .. } => ItemKind::Place,
            Action::MonitorInput { .. } => ItemKind::MonitorInput,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    contexts: Vec<Context>,
    #[serde(default)]
    active: Option<ContextId>,
}

/// This device's parts of contexts and the active one, persisted as
/// `contexts.json`.
pub struct ContextStore {
    path: PathBuf,
    contexts: Vec<Context>,
    active: Option<ContextId>,
}

impl ContextStore {
    /// A missing file is empty. A file edited by hand is bounded: the first of
    /// duplicate IDs, clean names, at most [`MAX_CONTEXTS`] contexts of at
    /// most [`MAX_CONTEXT_DEVICES`] devices other than `me`, and an active
    /// context that exists.
    pub fn load(home: &Path, me: DeviceId) -> Result<ContextStore> {
        let path = home.join("contexts.json");
        let file: File = read_json(&path)?.unwrap_or_default();
        let mut contexts: Vec<Context> = Vec::new();
        for mut c in file.contexts {
            if contexts.len() == MAX_CONTEXTS || contexts.iter().any(|o| o.id == c.id) {
                continue;
            }
            c.name = peer_name(&c.name);
            c.devices.retain(|d| *d != me);
            dedup(&mut c.devices);
            c.devices.truncate(MAX_CONTEXT_DEVICES);
            c.clipboard_off.retain(|d| *d != me);
            dedup(&mut c.clipboard_off);
            c.clipboard_off.truncate(MAX_CONTEXT_DEVICES);
            c.setup.normalize();
            c.actions.retain(|a| a.validate().is_ok());
            c.actions.truncate(MAX_ACTIONS);
            contexts.push(c);
        }
        let active = file.active.filter(|a| contexts.iter().any(|c| c.id == *a));
        Ok(ContextStore {
            path,
            contexts,
            active,
        })
    }

    pub fn list(&self) -> &[Context] {
        &self.contexts
    }

    pub fn get(&self, id: ContextId) -> Option<&Context> {
        self.contexts.iter().find(|c| c.id == id)
    }

    pub fn active(&self) -> Option<&Context> {
        self.active.and_then(|id| self.get(id))
    }

    /// Changes the contexts and the active one, then saves if something
    /// changed. An active context that is gone becomes none. Nothing changes
    /// if the file cannot be saved.
    pub fn edit<T>(
        &mut self,
        change: impl FnOnce(&mut Vec<Context>, &mut Option<ContextId>) -> T,
    ) -> Result<T> {
        let (mut contexts, mut active) = (self.contexts.clone(), self.active);
        let result = change(&mut contexts, &mut active);
        active = active.filter(|a| contexts.iter().any(|c| c.id == *a));
        if contexts != self.contexts || active != self.active {
            let file = File { contexts, active };
            write_json(&self.path, &file)?;
            (self.contexts, self.active) = (file.contexts, file.active);
        }
        Ok(result)
    }

    /// Removes a device that is no longer paired from every context: its
    /// entries, its clipboard pause and every item of the setups about it.
    pub fn forget(&mut self, id: DeviceId) -> Result<()> {
        self.edit(|contexts, _| {
            for c in contexts {
                c.devices.retain(|d| *d != id);
                c.clipboard_off.retain(|d| *d != id);
                c.setup.forget(id);
            }
        })
    }

    /// The context `text` names: its full ID, a unique prefix of at least
    /// [`MIN_CONTEXT_PREFIX`] hex digits, or its name (case ignored).
    pub fn resolve(&self, text: &str) -> Result<ContextId> {
        let text = text.trim();
        let lower = text.to_ascii_lowercase();
        let by_prefix = |c: &&Context| {
            lower.len() >= MIN_CONTEXT_PREFIX && c.id.to_string().starts_with(&lower)
        };
        let by_name = |c: &&Context| c.name.to_lowercase() == text.to_lowercase();
        let mut found = self.contexts.iter().filter(|c| by_prefix(c) || by_name(c));
        match (found.next(), found.next()) {
            (Some(c), None) => Ok(c.id),
            (Some(_), Some(_)) => Err(Error::Config(format!(
                "more than one context matches {text:?}; use its ID"
            ))),
            (None, _) => Err(Error::Config(format!("no context matches {text:?}"))),
        }
    }

    /// Whether another context here has `name` (case ignored).
    pub fn name_taken(&self, name: &str, except: Option<ContextId>) -> bool {
        let name = name.to_lowercase();
        let other = |c: &&Context| Some(c.id) != except;
        self.contexts
            .iter()
            .filter(other)
            .any(|c| c.name.to_lowercase() == name)
    }
}

/// Removes repeated entries, keeping the first of each.
pub fn dedup(devices: &mut Vec<DeviceId>) {
    let mut seen = Vec::new();
    devices.retain(|d| {
        let new = !seen.contains(d);
        seen.push(*d);
        new
    });
}

/// One step from a setup towards another, through the node's function for it.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Unplace(DeviceId),
    Place(Placement),
    NoKeyMap(DeviceId),
    KeyMap(DeviceId, KeyMap),
    /// Show nothing on this local monitor.
    Unview(ScreenInfo),
    View(ViewAssignment),
    Unlisten(DeviceId, AudioSource),
    /// A new listen, or one on another destination.
    Listen(AudioListen),
    Volume(DeviceId, AudioSource, u8),
    Mute(DeviceId, AudioSource, bool),
}

impl Change {
    /// The device that must be paired here for it; removals need none.
    pub fn paired_device(&self) -> Option<DeviceId> {
        match self {
            Change::Place(p) => Some(p.id),
            Change::KeyMap(id, _) | Change::Volume(id, ..) | Change::Mute(id, ..) => Some(*id),
            Change::View(v) => Some(v.peer),
            Change::Listen(l) => Some(l.peer),
            Change::Unplace(_) | Change::NoKeyMap(_) | Change::Unview(_) | Change::Unlisten(..) => {
                None
            }
        }
    }

    /// What it sets, in plain words. `name` names a device; `screens` are the
    /// local screens now.
    pub fn describe(&self, name: &dyn Fn(DeviceId) -> String, screens: &[ScreenInfo]) -> String {
        let sound = |id: &DeviceId, source: &AudioSource| format!("{}'s {source}", name(*id));
        match self {
            Change::Unplace(id) => format!("{} no longer placed", name(*id)),
            Change::Place(p) => describe_placement(p, name),
            Change::NoKeyMap(id) => format!("no key map for {}", name(*id)),
            Change::KeyMap(id, _) => format!("key map for {}", name(*id)),
            Change::Unview(monitor) => format!("{} shows nothing", describe_monitor(monitor)),
            Change::View(v) => describe_view(v, name, screens),
            Change::Unlisten(id, source) => format!("{} no longer plays", sound(id, source)),
            Change::Listen(l) => describe_listen(l, name),
            Change::Volume(id, source, volume) => {
                format!("{} at volume {volume}", sound(id, source))
            }
            Change::Mute(id, source, true) => format!("{} muted", sound(id, source)),
            Change::Mute(id, source, false) => format!("{} unmuted", sound(id, source)),
        }
    }
}

/// `screen 2560x1440 at 0,0`
fn describe_monitor(s: &ScreenInfo) -> String {
    format!("screen {}x{} at {},{}", s.width, s.height, s.x, s.y)
}

fn describe_placement(p: &Placement, name: &dyn Fn(DeviceId) -> String) -> String {
    format!("{} placed on the {}", name(p.id), p.side)
}

fn describe_view(
    v: &ViewAssignment,
    name: &dyn Fn(DeviceId) -> String,
    screens: &[ScreenInfo],
) -> String {
    let what = match v.target {
        DisplayTarget::Virtual(mode) => {
            format!("a new {}x{} display", mode.width, mode.height)
        }
        DisplayTarget::Screen(s) => describe_monitor(&s),
        // Never in a setup, see `Setup::normalize`.
        DisplayTarget::Camera => "the camera".into(),
    };
    let away = match screens.iter().any(|s| s.same_place(&v.monitor)) {
        true => "",
        false => " (that screen is not connected now)",
    };
    let (monitor, peer) = (describe_monitor(&v.monitor), name(v.peer));
    format!("{monitor} shows {what} of {peer}{away}")
}

fn describe_listen(l: &AudioListen, name: &dyn Fn(DeviceId) -> String) -> String {
    format!("{}'s {} plays on {}", name(l.peer), l.source, l.to)
}

/// Every item of a setup, as switching to it would set it, with the live
/// state of each display and sound that `view_state` and `listen_state` give.
pub fn describe_setup(
    setup: &Setup,
    name: &dyn Fn(DeviceId) -> String,
    screens: &[ScreenInfo],
    view_state: &dyn Fn(&ViewAssignment) -> Option<String>,
    listen_state: &dyn Fn(&AudioListen) -> Option<String>,
) -> Vec<ContextItem> {
    let item = |kind, text, state| ContextItem { text, state, kind };
    let placements =
        (setup.peers.iter()).map(|p| item(ItemKind::Placement, describe_placement(p, name), None));
    let keys = (setup.keys.iter()).map(|k| {
        item(
            ItemKind::KeyMap,
            format!("key map for {}", name(k.peer)),
            None,
        )
    });
    let views = (setup.views.iter()).map(|v| {
        item(
            ItemKind::Display,
            describe_view(v, name, screens),
            view_state(v),
        )
    });
    let listens = setup.listens.iter().map(|l| {
        let mut text = describe_listen(l, name);
        if l.volume != 100 {
            text.push_str(&format!(", volume {}", l.volume));
        }
        if l.muted {
            text.push_str(", muted");
        }
        item(ItemKind::Sound, text, listen_state(l))
    });
    placements.chain(keys).chain(views).chain(listens).collect()
}

/// The item of a save: what this device's part now holds.
pub fn saved_item(setup: &Setup) -> ItemReport {
    let count = |n: usize, one: &str, many: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    };
    let parts: Vec<String> = [
        count(setup.peers.len(), "placement", "placements"),
        count(setup.keys.len(), "key map", "key maps"),
        count(setup.views.len(), "display", "displays"),
        count(setup.listens.len(), "sound", "sounds"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let what = match parts.is_empty() {
        true => "nothing set".to_string(),
        false => parts.join(", "),
    };
    ItemReport {
        item: format!("saved this device's setup: {what}"),
        error: None,
    }
}

/// What makes `current` equal to `target`, by kind: placements, key maps,
/// views, listens, then volumes and mutes. Within each kind removals come
/// first, so that a placement on a side and a view on a monitor that another
/// leaves work. Views are compared by peer, monitor and target, not slot;
/// listens by peer and source.
pub fn changes(current: &Setup, target: &Setup) -> Vec<Change> {
    let mut out = Vec::new();
    for p in &current.peers {
        if !target.peers.iter().any(|t| t.id == p.id) {
            out.push(Change::Unplace(p.id));
        }
    }
    for p in &target.peers {
        if !current.peers.contains(p) {
            out.push(Change::Place(*p));
        }
    }
    for k in &current.keys {
        if !target.keys.iter().any(|t| t.peer == k.peer) {
            out.push(Change::NoKeyMap(k.peer));
        }
    }
    for k in &target.keys {
        if !current.keys.contains(k) {
            out.push(Change::KeyMap(k.peer, k.map.clone()));
        }
    }
    for v in &current.views {
        if !target
            .views
            .iter()
            .any(|t| t.monitor.same_place(&v.monitor))
        {
            out.push(Change::Unview(v.monitor));
        }
    }
    let same_view = |a: &ViewAssignment, b: &ViewAssignment| {
        a.peer == b.peer && a.monitor.same_place(&b.monitor) && a.target == b.target
    };
    for v in &target.views {
        if !current.views.iter().any(|c| same_view(c, v)) {
            out.push(Change::View(*v));
        }
    }
    let key = |l: &AudioListen| (l.peer, l.source);
    for l in &current.listens {
        if !target.listens.iter().any(|t| key(t) == key(l)) {
            out.push(Change::Unlisten(l.peer, l.source));
        }
    }
    // What a listen has after its step: a new one plays at full volume,
    // unmuted; a moved one keeps its volume and mute.
    let mut after = Vec::new();
    for l in &target.listens {
        let now = current.listens.iter().find(|c| key(c) == key(l));
        if now.is_none_or(|c| c.to != l.to) {
            out.push(Change::Listen(*l));
        }
        after.push(now.map_or((100, false), |c| (c.volume, c.muted)));
    }
    for (l, (volume, _)) in target.listens.iter().zip(&after) {
        if l.volume != *volume {
            out.push(Change::Volume(l.peer, l.source, l.volume));
        }
    }
    for (l, (_, muted)) in target.listens.iter().zip(&after) {
        if l.muted != *muted {
            out.push(Change::Mute(l.peer, l.source, l.muted));
        }
    }
    out
}

/// "Done" counts of a part: items that applied and items that failed, with
/// those that a note of [`sanitize_items`] stands for.
pub fn counts(items: &[ItemReport]) -> (usize, usize) {
    let (mut changed, mut failed) = (0usize, 0usize);
    for i in items {
        let (all, f) = note_counts(i).unwrap_or((1, usize::from(i.error.is_some())));
        changed = changed.saturating_add(all - f);
        failed = failed.saturating_add(f);
    }
    (changed, failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Destination;
    use crate::kvm::{PeerKeys, Side};
    use crate::video::DisplayMode;

    const A: DeviceId = DeviceId([1; 32]);
    const B: DeviceId = DeviceId([2; 32]);
    const ME: DeviceId = DeviceId([9; 32]);

    fn monitor(x: i32, scale_milli: u32) -> ScreenInfo {
        ScreenInfo {
            x,
            y: 0,
            width: 2560,
            height: 1440,
            scale_milli,
            primary: x == 0,
        }
    }

    fn virtual_display() -> DisplayTarget {
        DisplayTarget::Virtual(DisplayMode {
            width: 1920,
            height: 1080,
            refresh_mhz: 60_000,
            scale_milli: 1000,
        })
    }

    fn view(slot: u32, peer: DeviceId, x: i32) -> ViewAssignment {
        ViewAssignment {
            slot,
            peer,
            monitor: monitor(x, 1000),
            target: virtual_display(),
        }
    }

    fn listen(peer: DeviceId, source: AudioSource, to: Destination) -> AudioListen {
        AudioListen {
            peer,
            source,
            volume: 100,
            muted: false,
            to,
        }
    }

    fn name(id: DeviceId) -> String {
        match id {
            A => "MacBook".into(),
            other => other.short(),
        }
    }

    #[test]
    fn ids_are_32_hex_digits() {
        let id = ContextId([0xab; 16]);
        let text = id.to_string();
        assert_eq!(text, "ab".repeat(16));
        assert_eq!(id.short(), "abababab");
        assert_eq!(text.parse::<ContextId>().unwrap(), id);
        assert_eq!(text.to_uppercase().parse::<ContextId>().unwrap(), id);
        for bad in [
            "",
            "ab",
            &"ab".repeat(17),
            &format!("+{}", "a".repeat(31)),
            &"g".repeat(32),
        ] {
            assert!(bad.parse::<ContextId>().is_err(), "{bad:?}");
        }
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{text}\""));
        assert_eq!(serde_json::from_str::<ContextId>(&json).unwrap(), id);
    }

    #[test]
    fn a_file_edited_by_hand_is_bounded() {
        let home = crate::temp_dir("contexts-load");
        let ctx = |id: u8, name: &str, devices: &[DeviceId]| {
            let devices: Vec<String> = devices.iter().map(|d| format!("\"{d}\"")).collect();
            format!(
                r#"{{"id":"{}","name":"{name}","devices":[{}],"setup":{{"peers":[]}}}}"#,
                ContextId([id; 16]),
                devices.join(",")
            )
        };
        let many: Vec<DeviceId> = (10..40).map(|n| DeviceId([n; 32])).collect();
        let mut list = vec![
            ctx(1, "  Work\\u001b[31m  ", &[ME, A, A, B]),
            ctx(1, "duplicate", &[]),
            ctx(2, "\\n", &many),
        ];
        list.extend((3..40).map(|n| ctx(n, &format!("c{n}"), &[])));
        let file = format!(
            r#"{{"contexts":[{}],"active":"{}"}}"#,
            list.join(","),
            ContextId([200; 16])
        );
        std::fs::write(home.join("contexts.json"), file).unwrap();
        let store = ContextStore::load(&home, ME).unwrap();
        let list = store.list();
        assert_eq!(list.len(), MAX_CONTEXTS);
        assert_eq!(list[0].name, "Work[31m");
        assert_eq!(list[0].devices, [A, B], "without this device and repeats");
        assert_eq!(list[1].name, "Unnamed");
        assert_eq!(list[1].devices.len(), MAX_CONTEXT_DEVICES);
        assert!(
            store.active().is_none(),
            "an active context that is not there"
        );
        let long = "x".repeat(100);
        assert_eq!(peer_name(&long).chars().count(), MAX_CONTEXT_NAME);
        assert!(local_name(" \t ").is_err());
        assert!(
            ContextStore::load(&crate::temp_dir("contexts-none"), ME)
                .unwrap()
                .list()
                .is_empty()
        );
    }

    fn store_with(names: &[(&str, u8)]) -> ContextStore {
        let mut store = ContextStore::load(&crate::temp_dir("contexts-resolve"), ME).unwrap();
        store
            .edit(|contexts, _| {
                for (name, byte) in names {
                    let mut id = [*byte; 16];
                    id[15] = 0;
                    contexts.push(Context {
                        id: ContextId(id),
                        name: name.to_string(),
                        devices: vec![],
                        setup: Setup::default(),
                        clipboard_off: vec![],
                        saved_at: 0,
                        actions: vec![],
                        quiet: false,
                    });
                }
            })
            .unwrap();
        store
    }

    #[test]
    fn resolve_by_id_prefix_or_name() {
        let store = store_with(&[("Work", 0xab), ("Home", 0xac), ("Games", 0x12)]);
        let work = store.list()[0].id;
        assert_eq!(store.resolve(&work.to_string()).unwrap(), work);
        assert_eq!(store.resolve("abab").unwrap(), work);
        assert_eq!(store.resolve("ABAB").unwrap(), work);
        assert_eq!(store.resolve("work").unwrap(), work);
        assert_eq!(store.resolve(" HOME ").unwrap(), store.list()[1].id);
        assert!(store.resolve("aba").is_err(), "too short a prefix");
        assert!(store.resolve("nothing").is_err());
        // A prefix of one and the name of another.
        let store = store_with(&[("Work", 0xab), ("abab", 0x12)]);
        assert!(store.resolve("abab").is_err(), "ambiguous");
        assert!(store.name_taken("WORK", None));
        assert!(!store.name_taken("work", Some(store.list()[0].id)));
    }

    #[test]
    fn equal_setups_need_no_change_whatever_their_slots() {
        let setup = Setup {
            peers: vec![Placement {
                id: A,
                side: Side::Left,
            }],
            views: vec![view(0, A, 0), view(1, B, 2560)],
            keys: vec![PeerKeys {
                peer: A,
                map: KeyMap::presets(&["ctrl-is-command"]).unwrap(),
            }],
            listens: vec![listen(A, AudioSource::System, Destination::Speakers)],
        };
        assert!(changes(&setup, &setup).is_empty());
        let mut other = setup.clone();
        other.views = vec![view(5, B, 2560), view(7, A, 0)];
        // Another scale of the same place is the same monitor.
        other.views[1].monitor = monitor(0, 1500);
        assert!(changes(&setup, &other).is_empty());
    }

    #[test]
    fn removals_come_before_additions_of_each_kind() {
        let current = Setup {
            peers: vec![Placement {
                id: A,
                side: Side::Left,
            }],
            views: vec![view(0, A, 0)],
            ..Setup::default()
        };
        let target = Setup {
            peers: vec![
                Placement {
                    id: B,
                    side: Side::Left,
                },
                Placement {
                    id: A,
                    side: Side::Right,
                },
            ],
            views: vec![view(0, B, 2560)],
            ..Setup::default()
        };
        let list = changes(&current, &target);
        assert_eq!(
            list,
            [
                Change::Place(target.peers[0]),
                Change::Place(target.peers[1]),
                Change::Unview(monitor(0, 1000)),
                Change::View(target.views[0]),
            ]
        );
        // A goes from the left to nowhere, B takes its side.
        let target = Setup {
            peers: vec![Placement {
                id: B,
                side: Side::Left,
            }],
            ..Setup::default()
        };
        let list = changes(&current, &target);
        assert_eq!(list[0], Change::Unplace(A));
        assert_eq!(list[1], Change::Place(target.peers[0]));
        assert_eq!(list[2], Change::Unview(monitor(0, 1000)));
        let text = list[2].describe(&name, &[]);
        assert_eq!(text, "screen 2560x1440 at 0,0 shows nothing");
    }

    #[test]
    fn listens_compare_by_peer_and_source() {
        use AudioSource::{Microphone, System};
        use Destination::{Speakers, VirtualMicrophone};
        let current = Setup {
            listens: vec![
                listen(A, System, Speakers),
                listen(A, Microphone, Speakers),
                AudioListen {
                    volume: 30,
                    muted: true,
                    ..listen(B, System, Speakers)
                },
            ],
            ..Setup::default()
        };
        let target = Setup {
            listens: vec![
                // Moved: keeps volume and mute, so only the move.
                listen(A, Microphone, VirtualMicrophone),
                // Same place, other volume and mute.
                AudioListen {
                    volume: 50,
                    ..listen(B, System, Speakers)
                },
                // New, quieter and muted.
                AudioListen {
                    volume: 20,
                    muted: true,
                    ..listen(B, Microphone, Speakers)
                },
            ],
            ..Setup::default()
        };
        let list = changes(&current, &target);
        assert_eq!(
            list,
            [
                Change::Unlisten(A, System),
                Change::Listen(target.listens[0]),
                Change::Listen(target.listens[2]),
                Change::Volume(B, System, 50),
                Change::Volume(B, Microphone, 20),
                Change::Mute(B, System, false),
                Change::Mute(B, Microphone, true),
            ]
        );
        let texts: Vec<String> = list.iter().map(|c| c.describe(&name, &[])).collect();
        assert_eq!(texts[0], "MacBook's sound no longer plays");
        assert_eq!(
            texts[1],
            "MacBook's microphone plays on the virtual microphone"
        );
        assert!(texts[3].ends_with("'s sound at volume 50"), "{}", texts[3]);
        assert!(texts[5].ends_with("'s sound unmuted"), "{}", texts[5]);
    }

    #[test]
    fn view_items_say_what_is_shown_where() {
        let mut v = view(0, A, 0);
        let here = [monitor(0, 1000)];
        let text = Change::View(v).describe(&name, &here);
        assert_eq!(
            text,
            "screen 2560x1440 at 0,0 shows a new 1920x1080 display of MacBook"
        );
        v.target = DisplayTarget::Screen(ScreenInfo {
            width: 1920,
            height: 1080,
            ..monitor(0, 1000)
        });
        let text = Change::View(v).describe(&name, &[]);
        assert_eq!(
            text,
            "screen 2560x1440 at 0,0 shows screen 1920x1080 at 0,0 of MacBook \
             (that screen is not connected now)"
        );
    }

    fn program() -> String {
        if cfg!(windows) {
            r"C:\Program Files\Editor\editor.exe".into()
        } else {
            "/opt/Editor App/editor".into()
        }
    }

    #[test]
    fn actions_are_checked_and_read_from_later_versions() {
        let launch = Action::Launch {
            program: program(),
            args: vec!["--new-window".into(), "my file.txt".into()],
        };
        launch.validate().unwrap();
        assert_eq!(
            launch.to_string(),
            format!("open \"{}\" --new-window \"my file.txt\"", program())
        );
        let place = Action::Place {
            program: program(),
            monitor: monitor(2560, 1000),
            area: Area::Left,
        };
        place.validate().unwrap();
        assert!(
            place
                .to_string()
                .ends_with("on screen 2560x1440 at 2560,0, left half")
        );
        let input = |input| Action::MonitorInput {
            monitor: "DEL-a0b1-CN0ABC123".into(),
            name: "DELL U2720Q".into(),
            input,
        };
        assert_eq!(input(0x11).to_string(), "switch DELL U2720Q to HDMI 1");
        for bad in [
            Action::Launch {
                program: "editor".into(),
                args: vec![],
            },
            Action::Launch {
                program: String::new(),
                args: vec![],
            },
            Action::Launch {
                program: program(),
                args: vec!["a\nb".into()],
            },
            Action::Launch {
                program: format!("{}.CMD", program()),
                args: vec![],
            },
            Action::Launch {
                program: format!("{}.bat", program()),
                args: vec![],
            },
            Action::Launch {
                program: format!("{}.bat.", program()),
                args: vec![],
            },
            Action::Launch {
                program: format!("{}.Cmd . .", program()),
                args: vec![],
            },
            Action::Launch {
                program: program(),
                args: vec!["a".into(); MAX_ARGS + 1],
            },
            Action::Place {
                program: program(),
                monitor: ScreenInfo {
                    width: 0,
                    ..monitor(0, 1000)
                },
                area: Area::Full,
            },
            input(0),
            input(0x100),
            Action::MonitorInput {
                monitor: String::new(),
                name: "x".into(),
                input: 0x11,
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }

        // A file with a kind from a later version, an invalid action and too
        // many: the known valid ones stay, at most MAX_ACTIONS.
        let mut actions = vec![
            serde_json::json!({"kind": "teleport", "where": "mars"}),
            serde_json::to_value(&launch).unwrap(),
            serde_json::to_value(input(0)).unwrap(),
            serde_json::json!({"kind": "place", "program": program(), "monitor": monitor(0, 1000), "area": "top"}),
        ];
        actions.extend((0..20).map(|_| serde_json::to_value(input(0x0F)).unwrap()));
        // Settings edited by hand: this device and repeats in the pause, more
        // placements, views and key maps than can exist, and a camera, which must
        // never turn on by itself.
        let mut paused = vec![ME, A, A];
        paused.extend((10..40).map(|n| DeviceId([n; 32])));
        let setup = Setup {
            peers: (0..6)
                .map(|n| Placement {
                    id: DeviceId([n; 32]),
                    side: Side::Left,
                })
                .collect(),
            views: (0..20)
                .map(|n| ViewAssignment {
                    target: match n {
                        0 => DisplayTarget::Camera,
                        _ => virtual_display(),
                    },
                    ..view(n, A, n as i32 * 2560)
                })
                .collect(),
            keys: (0..70)
                .map(|n| PeerKeys {
                    peer: DeviceId([n; 32]),
                    map: KeyMap::presets(&["ctrl-is-command"]).unwrap(),
                })
                .collect(),
            listens: vec![],
        };
        let file = serde_json::json!({"contexts": [{
            "id": ContextId([1; 16]), "name": "Work", "setup": setup,
            "actions": actions, "quiet": true, "clipboard_off": paused,
        }]});
        let home = crate::temp_dir("contexts-actions");
        std::fs::write(home.join("contexts.json"), file.to_string()).unwrap();
        let store = ContextStore::load(&home, ME).unwrap();
        let c = &store.list()[0];
        assert_eq!(c.actions.len(), MAX_ACTIONS);
        assert_eq!(c.actions[0], launch);
        assert_eq!(c.actions[1], input(0x0F));
        assert!(c.quiet && c.has_own_settings());
        assert_eq!(c.clipboard_off.len(), MAX_CONTEXT_DEVICES);
        assert_eq!(c.clipboard_off[0], A, "without this device and repeats");
        assert!(!c.clipboard_off[1..].contains(&A));
        let s = &c.setup;
        assert_eq!((s.peers.len(), s.views.len(), s.keys.len()), (4, 16, 64));
        let camera = |v: &ViewAssignment| v.target == DisplayTarget::Camera;
        assert!(!s.views.iter().any(camera));
    }

    #[test]
    fn a_peers_reply_is_trimmed() {
        let items: Vec<ItemReport> = (0..100)
            .map(|_| ItemReport {
                item: format!("\x1b[2J{}\r\n", "i".repeat(500)),
                error: Some(format!("e\u{202E}{}", "e".repeat(500))),
            })
            .collect();
        let items = sanitize_items(items);
        assert_eq!(items[0].item.chars().count(), MAX_ITEM_CHARS);
        assert!(items[0].item.starts_with("[2Jiii"), "{}", items[0].item);
        let error = items[0].error.as_ref().unwrap();
        assert_eq!(error.chars().count(), MAX_ERROR_CHARS);
        assert!(!error.contains('\u{202E}'));
        // 360 bytes each: 22 fit in the reply, one more item says the rest.
        let last = items.last().unwrap();
        assert_eq!(items.len(), 23);
        assert_eq!(last.item, "78 more items not shown");
        assert_eq!(last.error.as_deref(), Some("78 of them failed"));
        assert_eq!(counts(&items), (0, 100), "dropped failures still count");

        // Half failed, 70 in all: the counts stay exact, and the note is not a
        // change of its own.
        let mixed: Vec<ItemReport> = (0..70)
            .map(|n| ItemReport {
                item: format!("item {n}"),
                error: (n % 2 == 1).then(|| "no".to_string()),
            })
            .collect();
        let mixed = sanitize_items(mixed);
        assert_eq!(mixed.len(), MAX_REPORT_ITEMS);
        assert_eq!(mixed.last().unwrap().item, "7 more items not shown");
        assert_eq!(counts(&mixed), (35, 35));
        // Sanitized again, as the requester does with a receiver's reply.
        assert_eq!(counts(&sanitize_items(mixed)), (35, 35));

        // 4-byte characters: capped by bytes as well, the reply in all too.
        let wide = "\u{1F600}".repeat(MAX_ERROR_CHARS);
        let items: Vec<ItemReport> = (0..MAX_REPORT_ITEMS)
            .map(|_| ItemReport {
                item: wide.clone(),
                error: Some(wide.clone()),
            })
            .collect();
        let items = sanitize_items(items);
        assert!(items.len() <= MAX_REPORT_ITEMS);
        assert!(items[0].item.len() <= MAX_ITEM_BYTES);
        assert!(items[0].error.as_ref().unwrap().len() <= MAX_ERROR_BYTES);
        let size = |i: &ItemReport| i.item.len() + i.error.as_ref().map_or(0, String::len);
        let total: usize = items.iter().map(size).sum();
        let note = items.last().unwrap();
        assert!(total <= MAX_REPLY_BYTES + note.item.len(), "{total}");
        assert!(note.item.ends_with("more items not shown"));
    }
}
