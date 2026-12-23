//! The desktop adapter on Linux (D60 point 2, D62, D63, D68): starting
//! programs, placing windows on sway, Hyprland and KWin through their own
//! interfaces (Wayland gives no client a common way) and in X11 sessions
//! through the window manager (`x11_windows`), switching monitor
//! inputs over `/dev/i2c-N`, and holding notifications on KDE Plasma
//! (`Inhibit`) and GNOME (`show-banners`). Compiled and linted in WSL, the
//! sysfs discovery and the GNOME rule tested, placement on a private
//! headless sway and KWin; the other OS calls have not run.

use futures_util::StreamExt;
use serde_json::Value;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tracing::{info, warn};
use wsf_core::ddc::{self, DDC_ADDRESS, EDID_ADDRESS, EDID_LEN, Edid, REPLY_DELAY, SET_DELAY};
use wsf_core::desktop::{Area, Desktop, DesktopAbilities, Launched, Monitor, Placed};
use wsf_core::protocol::ScreenInfo;
use wsf_core::{Error, Result};

use super::{SessionKind, x11_windows};
use crate::linux_place::{
    GET_TREE, I3_HEADER, KWIN_REPLY_PATH, MAX_REPLY, RUN_COMMAND, Rect, area_rect, dispatch_order,
    hyprland_batch, hyprland_ok, hyprland_version, hyprland_windows, i3_header, i3_message,
    kwin_script, sway_command, sway_success, sway_windows,
};

/// `ioctl` request that sets the I2C address of later reads and writes.
const I2C_SLAVE: u64 = 0x0703;
/// Written in the home while `wsf` holds GNOME's banners off (D60), so the
/// next start shows them again after a crash.
pub(crate) const RESTORE_FILE: &str = "notifications-off";
const GNOME_SCHEMA: &str = "org.gnome.desktop.notifications";
/// Tries of a DDC/CI request: monitors drop some.
const TRIES: usize = 3;
/// Capability fragments read at most.
const MAX_FRAGMENTS: usize = 256;
/// How long `gsettings` and a D-Bus call to the notification service get.
const SETTLE_TIME: Duration = Duration::from_secs(5);

const NO_PLACE: &str = "this desktop gives no app a way to place another app's windows (wsf can on sway, Hyprland, KDE Plasma 6 and in X11 sessions; GNOME has none)";
/// How long a compositor's IPC socket may take to answer.
const IPC_TIME: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Notifications {
    Kde,
    Gnome,
    Other,
}

fn notifications() -> Notifications {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let has = |name: &str| desktop.split(':').any(|d| d.eq_ignore_ascii_case(name));
    match () {
        _ if has("KDE") => Notifications::Kde,
        _ if has("GNOME") => Notifications::Gnome,
        _ => Notifications::Other,
    }
}

pub(super) fn is_kde() -> bool {
    notifications() == Notifications::Kde
}

/// A compositor `wsf` can place windows on (D68), found by its environment
/// when the adapter is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Placer {
    /// sway's IPC socket.
    Sway(PathBuf),
    /// Hyprland's request socket.
    Hyprland(PathBuf),
    /// KWin on Wayland, through scripts loaded over D-Bus.
    Kwin,
    /// The window manager of an X11 session.
    X11,
}

pub(super) fn placer() -> Option<Placer> {
    let var = |key| std::env::var_os(key).filter(|v| !v.is_empty());
    if let Some(socket) = var("SWAYSOCK") {
        return Some(Placer::Sway(socket.into()));
    }
    if let (Some(instance), Some(runtime)) =
        (var("HYPRLAND_INSTANCE_SIGNATURE"), var("XDG_RUNTIME_DIR"))
    {
        let socket = Path::new(&runtime)
            .join("hypr")
            .join(instance)
            .join(".socket.sock");
        return Some(Placer::Hyprland(socket));
    }
    if super::session() == Some(SessionKind::X11) {
        return Some(Placer::X11);
    }
    let wayland = super::session() == Some(SessionKind::Wayland);
    // Plasma 6 only: the script uses its API (`windowList`), and Plasma 5
    // never ran here.
    let plasma6 = std::env::var("KDE_SESSION_VERSION").as_deref() == Ok("6");
    (wayland && plasma6 && is_kde()).then_some(Placer::Kwin)
}

fn ipc_error(what: &str) -> impl Fn(std::io::Error) -> Error + '_ {
    move |e| Error::Desktop(format!("{what}: {e}"))
}

/// One sway IPC request on a connection of its own, and its JSON reply.
pub(super) fn sway_request(socket: &Path, kind: u32, payload: &str) -> Result<Value> {
    let failed = ipc_error("sway's IPC socket");
    let mut stream = UnixStream::connect(socket).map_err(&failed)?;
    stream.set_read_timeout(Some(IPC_TIME)).map_err(&failed)?;
    stream.set_write_timeout(Some(IPC_TIME)).map_err(&failed)?;
    stream
        .write_all(&i3_message(kind, payload.as_bytes()))
        .map_err(&failed)?;
    let mut header = [0; I3_HEADER];
    stream.read_exact(&mut header).map_err(&failed)?;
    let (len, _) = i3_header(&header).map_err(Error::Desktop)?;
    let mut body = vec![0; len];
    stream.read_exact(&mut body).map_err(&failed)?;
    serde_json::from_slice(&body).map_err(|e| Error::Desktop(format!("sway's reply: {e}")))
}

/// Floats and places each window of `pids`; returns how many.
fn sway_place(socket: &Path, pids: &[u32], rect: Rect) -> Result<usize> {
    let windows = sway_windows(&sway_request(socket, GET_TREE, "")?, pids);
    for &window in &windows {
        let reply = sway_request(socket, RUN_COMMAND, &sway_command(window, rect))?;
        sway_success(&reply).map_err(Error::Desktop)?;
    }
    Ok(windows.len())
}

/// One Hyprland request on a connection of its own (Hyprland waits for
/// nothing else while one is open), read to its end.
pub(super) fn hyprland_request(socket: &Path, request: &str) -> Result<String> {
    let failed = ipc_error("Hyprland's socket");
    let mut stream = UnixStream::connect(socket).map_err(&failed)?;
    stream.set_read_timeout(Some(IPC_TIME)).map_err(&failed)?;
    stream.set_write_timeout(Some(IPC_TIME)).map_err(&failed)?;
    stream.write_all(request.as_bytes()).map_err(&failed)?;
    let mut reply = Vec::new();
    (&mut stream)
        .take(MAX_REPLY as u64 + 1)
        .read_to_end(&mut reply)
        .map_err(&failed)?;
    if reply.len() > MAX_REPLY {
        return Err(Error::Desktop("Hyprland's reply is too long".into()));
    }
    Ok(String::from_utf8_lossy(&reply).into_owned())
}

/// Floats and places the windows of `pids` in the syntax Hyprland's version
/// takes, trying the other once where either may apply.
fn hyprland_place(socket: &Path, pids: &[u32], rect: Rect) -> Result<usize> {
    let json = |request| -> Result<Value> {
        let reply = hyprland_request(socket, request)?;
        serde_json::from_str(&reply).map_err(|e| Error::Desktop(format!("Hyprland's reply: {e}")))
    };
    let version = json("j/version").ok().and_then(|v| hyprland_version(&v));
    let windows = hyprland_windows(&json("j/clients")?, pids);
    if windows.is_empty() {
        return Ok(0);
    }
    let mut refusal = String::new();
    for &dispatch in dispatch_order(version) {
        let reply = hyprland_request(socket, &hyprland_batch(dispatch, &windows, rect))?;
        if hyprland_ok(&reply) {
            return Ok(windows.len());
        }
        refusal = reply.trim().chars().take(200).collect();
    }
    Err(Error::Desktop(format!("Hyprland refused it: {refusal}")))
}

const KWIN: &str = "org.kde.KWin";

/// Places the windows of `pids` with a KWin script ([`kwin_script`]), which
/// reports how many it placed.
fn kwin_place(pids: &[u32], rect: Rect) -> Result<usize> {
    let count = kwin_run(|reply_to| kwin_script(pids, rect, reply_to))?;
    count
        .parse()
        .map_err(|_| Error::Desktop(format!("the KWin script answered {count:?}")))
}

/// Runs a KWin script: written to a folder of its own, loaded, run and
/// unloaded over D-Bus, all within [`SETTLE_TIME`]. `script` makes its text
/// for the unique bus name it reports its one string to, with `callDBus`
/// to [`KWIN_REPLY_PATH`], method `Placed`; that string is returned.
pub(super) fn kwin_run(script: impl FnOnce(&str) -> Option<String> + Send) -> Result<String> {
    use std::hash::{BuildHasher, Hasher};
    // Not to be guessed by another user of a shared temporary folder.
    let random = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    let name = format!("wsf-place-{}-{random:016x}", std::process::id());
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from);
    let dir = base.join(&name);
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
        .create(&dir)
        .map_err(ipc_error("a folder for the KWin script"))?;
    let file = dir.join("script.js");
    let plugin = name.clone();
    let answer = on_bus("KWin", SETTLE_TIME, async move || {
        use ashpd::zbus::{Connection, Error as BusError, MessageStream, message::Type};
        let bus = Connection::session().await?;
        let me = bus.unique_name().map(|n| n.to_string()).unwrap_or_default();
        let text =
            script(&me).ok_or_else(|| BusError::Failure(format!("unexpected bus name {me:?}")))?;
        std::fs::write(&file, text).map_err(|e| BusError::Failure(e.to_string()))?;
        // Only KWin's own connection may answer.
        let owner = bus
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetNameOwner",
                &(KWIN,),
            )
            .await?;
        let owner: String = owner.body().deserialize()?;
        // Listening before the script runs, so its answer cannot be missed.
        let mut messages = MessageStream::from(&bus);
        let path = file.to_string_lossy().into_owned();
        let body = (path.as_str(), plugin.as_str());
        let loaded = bus
            .call_method(
                Some(KWIN),
                "/Scripting",
                Some(SCRIPTING),
                "loadScript",
                &body,
            )
            .await?;
        let id: i32 = loaded.body().deserialize()?;
        let ran = async {
            if id < 0 {
                return Err(BusError::Failure("KWin did not load the script".into()));
            }
            let object = format!("/Scripting/Script{id}");
            bus.call_method(Some(KWIN), object, Some("org.kde.kwin.Script"), "run", &())
                .await?;
            while let Some(message) = messages.next().await {
                let message = message?;
                let header = message.header();
                let ours = message.message_type() == Type::MethodCall
                    && header.sender().is_some_and(|s| s.as_str() == owner)
                    && header.path().is_some_and(|p| p.as_str() == KWIN_REPLY_PATH)
                    && header.member().is_some_and(|m| m.as_str() == "Placed");
                if ours {
                    let answer: String = message.body().deserialize()?;
                    let _ = bus.reply(&header, &()).await;
                    return Ok(answer);
                }
            }
            Err(BusError::Failure("the bus closed".into()))
        };
        let answer = ran.await;
        unload_script(&bus, &plugin).await?;
        answer
    });
    if answer.is_err() {
        // Also when the call above timed out before it could unload.
        let unloaded = on_bus("KWin", UNLOAD_TIME, async || {
            let bus = ashpd::zbus::Connection::session().await?;
            unload_script(&bus, &name).await
        });
        if let Err(e) = unloaded {
            warn!("the KWin script {name} may still be loaded: {e}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    answer
}

const SCRIPTING: &str = "org.kde.kwin.Scripting";
/// How long a second try to unload a KWin script may take.
const UNLOAD_TIME: Duration = Duration::from_secs(2);

/// Unloads the KWin script `name`; one that is not loaded is no error.
async fn unload_script(bus: &ashpd::zbus::Connection, name: &str) -> ashpd::zbus::Result<()> {
    let body = (name,);
    bus.call_method(
        Some(KWIN),
        "/Scripting",
        Some(SCRIPTING),
        "unloadScript",
        &body,
    )
    .await
    .map(drop)
}

/// The adapter. If GNOME's banners were left off by a `wsf` that stopped
/// without turning them on again, they are turned on here.
pub fn desktop(home: &Path) -> Box<dyn Desktop> {
    let restore = home.join(RESTORE_FILE);
    if restore.exists() {
        match set_banners(true).and_then(|()| Ok(std::fs::remove_file(&restore)?)) {
            Ok(()) => info!("GNOME notification banners shown again after an earlier stop"),
            Err(e) => warn!("cannot show GNOME notification banners again: {e}"),
        }
    }
    Box::new(LinuxDesktop {
        restore,
        notifications: notifications(),
        placer: placer(),
        inhibit: None,
    })
}

struct LinuxDesktop {
    restore: PathBuf,
    notifications: Notifications,
    placer: Option<Placer>,
    /// KDE: the bus connection and the cookie of the inhibition. Plasma lifts
    /// it when the connection closes.
    inhibit: Option<(ashpd::zbus::Connection, u32)>,
}

impl Desktop for LinuxDesktop {
    fn abilities(&self) -> DesktopAbilities {
        DesktopAbilities {
            launch: None,
            place: match self.placer {
                Some(_) => None,
                None => Some(NO_PLACE.into()),
            },
            monitors: None,
            quiet: match self.notifications {
                Notifications::Kde | Notifications::Gnome => None,
                Notifications::Other => {
                    Some("only GNOME and KDE Plasma let an app hold notifications".into())
                }
            },
        }
    }

    fn launch(&mut self, program: &Path, args: &[String]) -> Result<Launched> {
        let running = is_running(Path::new("/proc"), program);
        if running == Some(true) {
            return Ok(Launched::AlreadyRunning);
        }
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(dir) = program.parent() {
            command.current_dir(dir);
        }
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .spawn()
            .map_err(|e| Error::Desktop(format!("cannot start it: {e}")))?;
        // ponytail: one waiting thread per started program, so it leaves no
        // zombie; a reaper for all of them if programs are started often.
        std::thread::spawn(move || child.wait());
        Ok(match running {
            Some(_) => Launched::Started,
            None => Launched::StartedUnchecked,
        })
    }

    fn place(&mut self, program: &Path, screen: &ScreenInfo, area: Area) -> Result<Placed> {
        let Some(placer) = &self.placer else {
            return Err(Error::Desktop(NO_PLACE.into()));
        };
        let Some(pids) = pids_of(Path::new("/proc"), program) else {
            return Err(Error::Desktop(
                "its processes run another image (a link to a file of another name, or a script), so its windows cannot be found".into(),
            ));
        };
        if pids.is_empty() {
            return Ok(Placed::NoWindow);
        }
        let rect = area_rect(screen, area);
        let windows = match placer {
            Placer::Sway(socket) => sway_place(socket, &pids, rect)?,
            Placer::Hyprland(socket) => hyprland_place(socket, &pids, rect)?,
            Placer::Kwin => kwin_place(&pids, rect)?,
            Placer::X11 => return x11_windows::place(&pids, screen, area),
        };
        Ok(match windows {
            0 => Placed::NoWindow,
            windows => Placed::Moved {
                windows,
                not_sized: 0,
            },
        })
    }

    fn monitors(&mut self) -> Result<Vec<Monitor>> {
        let found = bus_monitors(Path::new("/sys"))?;
        let monitors = found.into_iter().filter_map(|(bus, edid)| {
            let inputs = capabilities(&bus).map_or_else(Vec::new, |caps| ddc::inputs(&caps));
            let current = current_input(&bus);
            (current.is_some() || !inputs.is_empty()).then(|| Monitor {
                key: edid.key(),
                name: edid.display_name(),
                inputs,
                current,
            })
        });
        Ok(monitors.collect())
    }

    fn set_input(&mut self, key: &str, value: u16) -> Result<Option<u16>> {
        let found = bus_monitors(Path::new("/sys"))?;
        let Some((bus, _)) = found.into_iter().find(|(_, edid)| edid.key() == key) else {
            return Err(Error::Desktop(
                "that monitor is not connected to this device now".into(),
            ));
        };
        bus.address(DDC_ADDRESS)?;
        bus.write(&ddc::set_vcp(ddc::VCP_INPUT, value))?;
        std::thread::sleep(SET_DELAY * 2);
        Ok(current_input(&bus))
    }

    fn set_quiet(&mut self, on: bool) -> Result<()> {
        match self.notifications {
            Notifications::Kde if on => {
                if self.inhibit.is_none() {
                    self.inhibit = Some(kde_inhibit()?);
                }
                Ok(())
            }
            Notifications::Kde => match self.inhibit.take() {
                // The connection is dropped either way; whether that ends a
                // hold that `UnInhibit` could not is not known, so a failure is
                // reported (the node counts notifications as shown anyway).
                Some((bus, cookie)) => kde_uninhibit(bus, cookie),
                None => Ok(()),
            },
            Notifications::Gnome => gnome_quiet(&self.restore, on),
            Notifications::Other => Err(Error::Desktop(self.abilities().quiet.unwrap_or_default())),
        }
    }
}

/// What `/proc/<pid>/exe` shows for a process of `program`: the program's
/// path resolved. `None` when it resolves to a file of another name, such as
/// a snap's link to `/usr/bin/snap`, or a script (`#!`), which runs as its
/// interpreter: their processes run another image, so whether it runs
/// cannot be told.
pub(crate) fn expected_exe(program: &Path) -> Option<PathBuf> {
    let resolved = std::fs::canonicalize(program).ok()?;
    let mut start = [0u8; 2];
    let read = File::open(&resolved).and_then(|mut f| f.read_exact(&mut start));
    let script = read.is_ok() && start == *b"#!";
    (resolved.file_name() == program.file_name() && !script).then_some(resolved)
}

/// Whether a process runs `program` ([`pids_of`]).
pub(crate) fn is_running(proc: &Path, program: &Path) -> Option<bool> {
    pids_of(proc, program).map(|pids| !pids.is_empty())
}

/// The processes that run `program`, by the targets of `<proc>/<pid>/exe`;
/// `None` when that cannot be told ([`expected_exe`]). Processes of other
/// users cannot be read and do not count.
pub(crate) fn pids_of(proc: &Path, program: &Path) -> Option<Vec<u32>> {
    let program = expected_exe(program)?;
    let Ok(entries) = std::fs::read_dir(proc) else {
        return Some(Vec::new());
    };
    let pids = entries
        .flatten()
        .filter_map(|e| Some((e.file_name().to_str()?.parse::<u32>().ok()?, e.path())));
    let runs = |(_, dir): &(u32, PathBuf)| {
        std::fs::read_link(dir.join("exe")).is_ok_and(|exe| exe == program)
    };
    Some(pids.filter(runs).map(|(pid, _)| pid).collect())
}

/// The I2C buses of connected monitors: each connected DRM connector's `ddc`
/// link and its own `i2c-N` folders (DisplayPort AUX), and the buses NVIDIA's
/// driver names "NVIDIA i2c adapter", as it links none. Other buses of a
/// graphics card (its power controller, for example) are never probed.
pub(crate) fn display_buses(sysfs: &Path) -> Vec<u32> {
    let number = |path: &Path| {
        let name = path.file_name()?.to_str()?;
        name.strip_prefix("i2c-")?.parse::<u32>().ok()
    };
    let read = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut buses = Vec::new();
    for connector in read(sysfs.join("class/drm")) {
        let dir = connector.path();
        let status = std::fs::read_to_string(dir.join("status")).unwrap_or_default();
        if status.trim() != "connected" {
            continue;
        }
        let link = std::fs::canonicalize(dir.join("ddc")).ok();
        buses.extend(link.as_deref().and_then(number));
        buses.extend(read(dir).filter_map(|e| number(&e.path())));
    }
    for bus in read(sysfs.join("bus/i2c/devices")) {
        let name = std::fs::read_to_string(bus.path().join("name")).unwrap_or_default();
        if name.starts_with("NVIDIA i2c adapter") {
            buses.extend(number(&bus.path()));
        }
    }
    buses.sort_unstable();
    buses.dedup();
    buses
}

/// The EDIDs of the connected DRM connectors (`/sys/class/drm/*/edid`).
pub(crate) fn connector_edids(sysfs: &Path) -> Vec<Edid> {
    let Ok(entries) = std::fs::read_dir(sysfs.join("class/drm")) else {
        return Vec::new();
    };
    let edids = entries.flatten().filter_map(|e| {
        let mut bytes = Vec::new();
        let file = File::open(e.path().join("edid")).ok()?;
        file.take(4096).read_to_end(&mut bytes).ok()?;
        Edid::parse(&bytes).ok()
    });
    edids.collect()
}

/// An open `/dev/i2c-N`.
struct Bus(File);

impl Bus {
    fn open(number: u32) -> std::io::Result<Bus> {
        let path = format!("/dev/i2c-{number}");
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map(Bus)
    }

    fn address(&self, address: u16) -> Result<()> {
        // SAFETY: an ioctl on a descriptor this struct owns, with an integer
        // argument.
        let done = unsafe {
            libc::ioctl(
                self.0.as_raw_fd(),
                I2C_SLAVE as _,
                libc::c_ulong::from(address),
            )
        };
        match done {
            0.. => Ok(()),
            _ => Err(Error::Desktop(format!(
                "cannot address the monitor on the bus: {}",
                std::io::Error::last_os_error()
            ))),
        }
    }

    fn write(&self, bytes: &[u8]) -> Result<()> {
        (&self.0)
            .write_all(bytes)
            .map_err(|e| Error::Desktop(format!("cannot write to the monitor: {e}")))
    }

    fn read(&self, len: usize) -> Result<Vec<u8>> {
        let mut bytes = vec![0; len];
        (&self.0)
            .read_exact(&mut bytes)
            .map_err(|e| Error::Desktop(format!("cannot read from the monitor: {e}")))?;
        Ok(bytes)
    }

    fn edid(&self) -> Result<Edid> {
        self.address(EDID_ADDRESS)?;
        self.write(&[0])?;
        Edid::parse(&self.read(EDID_LEN)?)
    }

    /// One DDC/CI request and its reply's data; `None` for the null message.
    fn ask(&self, packet: &[u8], reply_len: usize) -> Result<Option<Vec<u8>>> {
        self.address(DDC_ADDRESS)?;
        self.write(packet)?;
        std::thread::sleep(REPLY_DELAY);
        let bytes = self.read(reply_len)?;
        Ok(ddc::reply(&bytes)?.map(<[u8]>::to_vec))
    }
}

/// The monitors on display adapters' buses that answer at the EDID address,
/// one per key, limited to connected connectors when the DRM driver lists
/// them.
fn bus_monitors(sysfs: &Path) -> Result<Vec<(Bus, Edid)>> {
    let any_device = std::fs::read_dir("/dev")
        .map(|d| {
            d.flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with("i2c-"))
        })
        .unwrap_or(false);
    if !any_device {
        return Err(Error::Desktop(
            "there is no /dev/i2c-N: load the i2c-dev module (sudo modprobe i2c-dev)".into(),
        ));
    }
    let connected: Vec<String> = connector_edids(sysfs).iter().map(Edid::key).collect();
    let (mut found, mut denied): (Vec<(Bus, Edid)>, Vec<u32>) = (Vec::new(), Vec::new());
    for number in display_buses(sysfs) {
        let bus = match Bus::open(number) {
            Ok(bus) => bus,
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                denied.push(number);
                continue;
            }
            Err(_) => continue,
        };
        let Ok(edid) = bus.edid() else {
            continue;
        };
        let key = edid.key();
        let shown = connected.is_empty() || connected.contains(&key);
        if shown && !found.iter().any(|(_, e)| e.key() == key) {
            found.push((bus, edid));
        }
    }
    if found.is_empty()
        && let Some(number) = denied.first()
    {
        return Err(Error::Desktop(format!(
            "this user needs read and write on /dev/i2c-{number}: the i2c group or a udev rule such as ddcutil's"
        )));
    }
    Ok(found)
}

fn current_input(bus: &Bus) -> Option<u16> {
    (0..TRIES).find_map(|_| {
        let data = bus.ask(&ddc::get_vcp(ddc::VCP_INPUT), 12).ok()??;
        ddc::vcp_value(&data, ddc::VCP_INPUT)
            .ok()
            .map(|v| v.current)
    })
}

/// The capabilities string, fragment by fragment until an empty one.
fn capabilities(bus: &Bus) -> Option<String> {
    let mut caps = Vec::new();
    for _ in 0..MAX_FRAGMENTS {
        let offset = u16::try_from(caps.len()).ok()?;
        let fragment = (0..TRIES).find_map(|_| {
            let data = bus.ask(&ddc::capabilities(offset), 40).ok()??;
            ddc::capability_fragment(&data, offset)
                .ok()
                .map(<[u8]>::to_vec)
        })?;
        if fragment.is_empty() || caps.len() + fragment.len() > ddc::MAX_CAPABILITIES {
            break;
        }
        caps.extend(fragment);
        std::thread::sleep(SET_DELAY);
    }
    Some(String::from_utf8_lossy(&caps).into_owned())
}

/// What turning GNOME's quiet `on` sets `show-banners` to, given whether the
/// banners show now and whether the restore file exists. Banners that were
/// already off are left alone and write no file, and only a restore file
/// turns them on again.
pub(crate) fn gnome_change(on: bool, banners_shown: bool, restore_file: bool) -> Option<bool> {
    match (on, banners_shown, restore_file) {
        (true, true, _) => Some(false),
        (true, false, _) => None,
        (false, _, true) => Some(true),
        (false, _, false) => None,
    }
}

fn gnome_quiet(restore: &Path, on: bool) -> Result<()> {
    let shown = !on || banners_shown()?;
    match gnome_change(on, shown, restore.exists()) {
        Some(false) => {
            // The file first: a crash in between still shows them again.
            std::fs::write(restore, "wsf turned GNOME's notification banners off\n")?;
            set_banners(false)
        }
        Some(true) => {
            set_banners(true)?;
            Ok(std::fs::remove_file(restore)?)
        }
        None => Ok(()),
    }
}

/// `gsettings` with `args`, given [`SETTLE_TIME`] before it is stopped.
fn gsettings(args: &[&str]) -> Result<String> {
    let mut child = Command::new("gsettings")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::Desktop(format!("cannot run gsettings: {e}")))?;
    let deadline = Instant::now() + SETTLE_TIME;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Desktop("gsettings did not answer in time".into()));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // Both are a line or two, well within a pipe's buffer.
    let (mut out, mut error) = (String::new(), String::new());
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut out);
    }
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut error);
    }
    if !status.success() {
        return Err(Error::Desktop(format!(
            "gsettings failed: {}",
            error.trim()
        )));
    }
    Ok(out.trim().to_string())
}

fn banners_shown() -> Result<bool> {
    Ok(gsettings(&["get", GNOME_SCHEMA, "show-banners"])? != "false")
}

fn set_banners(shown: bool) -> Result<()> {
    let value = if shown { "true" } else { "false" };
    gsettings(&["set", GNOME_SCHEMA, "show-banners", value]).map(drop)
}

const NOTIFICATION_SERVICE: &str = "the notification service";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";

/// Runs a D-Bus exchange on a thread and runtime of its own: the caller is
/// a blocking thread of the node's runtime.
fn on_bus<T: Send>(
    what: &str,
    limit: Duration,
    exchange: impl AsyncFnOnce() -> ashpd::zbus::Result<T> + Send,
) -> Result<T> {
    let run = || {
        let rt = super::runtime()?;
        // The timer is made inside the runtime: tokio's timers need one.
        match rt.block_on(async { tokio::time::timeout(limit, exchange()).await }) {
            Err(_) => Err(Error::Desktop(format!("{what} did not answer in time"))),
            Ok(done) => done.map_err(|e| Error::Desktop(format!("{what}: {e}"))),
        }
    };
    std::thread::scope(|s| s.spawn(run).join())
        .unwrap_or_else(|_| Err(Error::Desktop("the D-Bus call stopped".into())))
}

/// Plasma's `Inhibit`, on a connection kept while it holds.
fn kde_inhibit() -> Result<(ashpd::zbus::Connection, u32)> {
    on_bus(NOTIFICATION_SERVICE, SETTLE_TIME, async || {
        let bus = ashpd::zbus::Connection::session().await?;
        let hints: HashMap<&str, ashpd::zbus::Variant<'_>> = HashMap::new();
        let body = ("wsf", "Another device controls this one", hints);
        let reply = bus
            .call_method(
                Some(NOTIFICATIONS),
                NOTIFICATIONS_PATH,
                Some(NOTIFICATIONS),
                "Inhibit",
                &body,
            )
            .await?;
        let cookie: u32 = reply.body().deserialize()?;
        Ok((bus, cookie))
    })
}

/// Shows a notification for `time` milliseconds, in place of the one numbered `replaces` if
/// that is not 0. Returns its number.
pub fn notify(replaces: u32, title: &str, body: &str, time: i32) -> Result<u32> {
    let body = body.replace('&', "&amp;").replace('<', "&lt;");
    on_bus(NOTIFICATION_SERVICE, SETTLE_TIME, async || {
        let bus = ashpd::zbus::Connection::session().await?;
        let hints: HashMap<&str, ashpd::zbus::Variant<'_>> = HashMap::from([
            ("desktop-entry", "wsf-viewer".into()),
            ("transient", true.into()),
        ]);
        let actions: [&str; 0] = [];
        let shown = (
            "Workstation Fabric",
            replaces,
            "edit-paste",
            title,
            body.as_str(),
            &actions[..],
            hints,
            time,
        );
        let reply = bus
            .call_method(
                Some(NOTIFICATIONS),
                NOTIFICATIONS_PATH,
                Some(NOTIFICATIONS),
                "Notify",
                &shown,
            )
            .await?;
        reply.body().deserialize()
    })
}

fn kde_uninhibit(bus: ashpd::zbus::Connection, cookie: u32) -> Result<()> {
    on_bus(NOTIFICATION_SERVICE, SETTLE_TIME, async move || {
        let body = (cookie,);
        let call = bus.call_method(
            Some(NOTIFICATIONS),
            NOTIFICATIONS_PATH,
            Some(NOTIFICATIONS),
            "UnInhibit",
            &body,
        );
        call.await.map(drop)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wsf-desktop-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Only reads the list of processes.
    #[test]
    fn the_test_itself_counts_as_running() {
        let me = std::env::current_exe().unwrap();
        assert_eq!(is_running(Path::new("/proc"), &me), Some(true));
        let missing = me.with_file_name("no-such-program");
        assert_eq!(is_running(Path::new("/proc"), &missing), None);
    }

    /// A program, a link to it under the same name, and a link to a file of
    /// another name, as snaps install them.
    #[test]
    fn links_to_a_file_of_another_name_cannot_be_checked() {
        use std::os::unix::fs::symlink;
        let dir = temp("links");
        let (real, bin) = (dir.join("opt/app"), dir.join("bin"));
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(real.join("app"), b"").unwrap();
        std::fs::write(real.join("snap"), b"").unwrap();
        symlink(real.join("app"), bin.join("app")).unwrap();
        symlink(real.join("snap"), bin.join("firefox")).unwrap();
        std::fs::write(real.join("wrapper"), b"#!/bin/sh\nexec /opt/app/app\n").unwrap();
        let resolved = std::fs::canonicalize(real.join("app")).unwrap();
        assert_eq!(expected_exe(&real.join("app")), Some(resolved.clone()));
        assert_eq!(expected_exe(&bin.join("app")), Some(resolved));
        assert_eq!(expected_exe(&bin.join("firefox")), None);
        assert_eq!(expected_exe(&real.join("wrapper")), None, "a script");
        assert_eq!(expected_exe(&bin.join("missing")), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A folder tree shaped like sysfs: a GPU with a connected connector (a
    /// `ddc` link and an AUX bus), a disconnected one, a bus of the GPU that
    /// no connector uses, an SMBus controller's bus and an NVIDIA bus.
    #[test]
    fn buses_of_connected_monitors_and_connector_edids() {
        use std::os::unix::fs::symlink;
        let sysfs = temp("sysfs");
        let gpu = sysfs.join("devices/pci0000:00/0000:01:00.0");
        let smbus = sysfs.join("devices/pci0000:00/0000:00:1f.4");
        let nvidia = sysfs.join("devices/pci0000:00/0000:02:00.0");
        let devices = sysfs.join("bus/i2c/devices");
        std::fs::create_dir_all(&devices).unwrap();
        let bus = |parent: &Path, n: u32, name: &str| {
            let dir = parent.join(format!("i2c-{n}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("name"), format!("{name}\n")).unwrap();
            symlink(&dir, devices.join(format!("i2c-{n}"))).unwrap();
            dir
        };
        let connected_ddc = bus(&gpu, 5, "AMDGPU DM i2c hw bus 0");
        let disconnected_ddc = bus(&gpu, 6, "AMDGPU DM i2c hw bus 1");
        bus(&gpu, 3, "AMDGPU SMU 0");
        bus(&smbus, 0, "SMBus I801 adapter");
        bus(&nvidia, 9, "NVIDIA i2c adapter 1 at 2:00.0");

        let drm = sysfs.join("class/drm");
        let (dp, hdmi) = (drm.join("card1-DP-1"), drm.join("card1-HDMI-A-1"));
        for (connector, ddc, status) in [
            (&dp, &connected_ddc, "connected"),
            (&hdmi, &disconnected_ddc, "disconnected"),
        ] {
            std::fs::create_dir_all(connector).unwrap();
            std::fs::write(connector.join("status"), format!("{status}\n")).unwrap();
            symlink(ddc, connector.join("ddc")).unwrap();
        }
        // The DisplayPort connector's AUX bus.
        std::fs::create_dir_all(dp.join("i2c-7")).unwrap();
        assert_eq!(display_buses(&sysfs), [5, 7, 9]);

        std::fs::write(dp.join("edid"), edid()).unwrap();
        // Not connected: an empty file.
        std::fs::write(hdmi.join("edid"), b"").unwrap();
        let found = connector_edids(&sysfs);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].key(), "DEL-a0b1-CN0ABC123");
        let _ = std::fs::remove_dir_all(sysfs);
    }

    /// A base block: `DEL`, product 0xA0B1, serial text `CN0ABC123`.
    fn edid() -> Vec<u8> {
        let mut b = vec![0u8; 128];
        b[..8].copy_from_slice(&[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
        let id: u16 = (4 << 10) | (5 << 5) | 12;
        b[8..10].copy_from_slice(&id.to_be_bytes());
        b[10..12].copy_from_slice(&0xA0B1u16.to_le_bytes());
        b[72..77].copy_from_slice(&[0, 0, 0, 0xFF, 0]);
        b[77..87].copy_from_slice(b"CN0ABC123\n");
        let sum = b[..127].iter().fold(0u8, |a, x| a.wrapping_add(*x));
        b[127] = 0u8.wrapping_sub(sum);
        b
    }

    #[test]
    fn gnome_banners_are_restored_only_when_turned_off_here() {
        // Shown: turned off (after the restore file is written).
        assert_eq!(gnome_change(true, true, false), Some(false));
        // Already off by the user: left alone, no file.
        assert_eq!(gnome_change(true, false, false), None);
        // Off with the file: on again; without it, left alone.
        assert_eq!(gnome_change(false, false, true), Some(true));
        assert_eq!(gnome_change(false, false, false), None);
    }
}
