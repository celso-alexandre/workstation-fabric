//! The desktop adapter on Linux (D60 point 2, D62, D63): starting programs,
//! switching monitor inputs over `/dev/i2c-N`, and holding notifications on
//! KDE Plasma (`Inhibit`) and GNOME (`show-banners`). Placing windows is not
//! built: Wayland gives no client a way to place another's windows. Compiled
//! and linted in WSL, the sysfs discovery and the GNOME rule tested; none of
//! the OS calls has run.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tracing::{info, warn};
use wsf_core::ddc::{self, DDC_ADDRESS, EDID_ADDRESS, EDID_LEN, Edid, REPLY_DELAY, SET_DELAY};
use wsf_core::desktop::{Area, Desktop, DesktopAbilities, Launched, Monitor, Placed};
use wsf_core::protocol::ScreenInfo;
use wsf_core::{Error, Result};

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

const NO_PLACE: &str = "Linux desktops give no app a way to place another app's windows on Wayland (sway, Hyprland and KWin each have their own, GNOME none)";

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
        inhibit: None,
    })
}

struct LinuxDesktop {
    restore: PathBuf,
    notifications: Notifications,
    /// KDE: the bus connection and the cookie of the inhibition. Plasma lifts
    /// it when the connection closes.
    inhibit: Option<(ashpd::zbus::Connection, u32)>,
}

impl Desktop for LinuxDesktop {
    fn abilities(&self) -> DesktopAbilities {
        DesktopAbilities {
            launch: None,
            place: Some(NO_PLACE.into()),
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
        if is_running(Path::new("/proc"), program) {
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
        Ok(Launched::Started)
    }

    fn place(&mut self, _: &Path, _: &ScreenInfo, _: Area) -> Result<Placed> {
        Err(Error::Desktop(NO_PLACE.into()))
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
                Some((bus, cookie)) => kde_uninhibit(bus, cookie),
                None => Ok(()),
            },
            Notifications::Gnome => gnome_quiet(&self.restore, on),
            Notifications::Other => Err(Error::Desktop(self.abilities().quiet.unwrap_or_default())),
        }
    }
}

/// Whether a process runs `program`, by the targets of `<proc>/<pid>/exe`.
/// Processes of other users cannot be read and do not count.
pub(crate) fn is_running(proc: &Path, program: &Path) -> bool {
    let Ok(program) = std::fs::canonicalize(program) else {
        return false;
    };
    let Ok(entries) = std::fs::read_dir(proc) else {
        return false;
    };
    let pids = entries.flatten().filter(|e| {
        e.file_name()
            .to_str()
            .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
    });
    pids.filter_map(|e| std::fs::read_link(e.path().join("exe")).ok())
        .any(|exe| exe == program)
}

/// The numbers of the I2C buses that belong to a display adapter: a device
/// above the bus has a PCI class starting with `0x03`.
pub(crate) fn display_buses(sysfs: &Path) -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir(sysfs.join("bus/i2c/devices")) else {
        return Vec::new();
    };
    let mut buses: Vec<u32> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let number = name.strip_prefix("i2c-")?.parse().ok()?;
            let path = std::fs::canonicalize(e.path()).ok()?;
            display_parent(sysfs, &path).then_some(number)
        })
        .collect();
    buses.sort_unstable();
    buses
}

/// Whether a folder above `path`, inside `sysfs`, is a display adapter.
fn display_parent(sysfs: &Path, path: &Path) -> bool {
    let sysfs = std::fs::canonicalize(sysfs).unwrap_or_else(|_| sysfs.to_path_buf());
    let mut at = path.parent();
    // Bounded: sysfs is a few levels deep.
    for _ in 0..16 {
        let Some(dir) = at.filter(|d| d.starts_with(&sysfs) && *d != sysfs) else {
            return false;
        };
        let class = std::fs::read_to_string(dir.join("class")).unwrap_or_default();
        if class.trim().starts_with("0x03") {
            return true;
        }
        at = dir.parent();
    }
    false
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

fn gsettings(args: &[&str]) -> Result<String> {
    let output = Command::new("gsettings")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Error::Desktop(format!("cannot run gsettings: {e}")))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Desktop(format!(
            "gsettings failed: {}",
            error.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn banners_shown() -> Result<bool> {
    Ok(gsettings(&["get", GNOME_SCHEMA, "show-banners"])? != "false")
}

fn set_banners(shown: bool) -> Result<()> {
    let value = if shown { "true" } else { "false" };
    gsettings(&["set", GNOME_SCHEMA, "show-banners", value]).map(drop)
}

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";

/// Runs a D-Bus exchange on a thread and runtime of its own: the caller is
/// a blocking thread of the node's runtime.
fn on_bus<T: Send>(exchange: impl AsyncFnOnce() -> ashpd::zbus::Result<T> + Send) -> Result<T> {
    let run = || {
        let rt = super::runtime()?;
        rt.block_on(exchange())
            .map_err(|e| Error::Desktop(format!("the notification service: {e}")))
    };
    std::thread::scope(|s| s.spawn(run).join())
        .unwrap_or_else(|_| Err(Error::Desktop("the D-Bus call stopped".into())))
}

/// Plasma's `Inhibit`, on a connection kept while it holds.
fn kde_inhibit() -> Result<(ashpd::zbus::Connection, u32)> {
    on_bus(async || {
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

fn kde_uninhibit(bus: ashpd::zbus::Connection, cookie: u32) -> Result<()> {
    on_bus(async move || {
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
        assert!(is_running(Path::new("/proc"), &me));
        assert!(!is_running(
            Path::new("/proc"),
            &me.with_file_name("no-such-program")
        ));
    }

    /// A folder tree shaped like sysfs: a GPU with a bus and a connector, an
    /// SMBus controller with a bus, and a bus without a device above it.
    #[test]
    fn buses_of_display_adapters_and_connector_edids() {
        use std::os::unix::fs::symlink;
        let sysfs = temp("sysfs");
        let gpu = sysfs.join("devices/pci0000:00/0000:01:00.0");
        let smbus = sysfs.join("devices/pci0000:00/0000:00:1f.4");
        for (dir, class) in [(&gpu, "0x030000\n"), (&smbus, "0x0c0500\n")] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("class"), class).unwrap();
        }
        let gpu_bus = gpu.join("drm/card1/card1-DP-1/i2c-7");
        let smbus_bus = smbus.join("i2c-0");
        let virtual_bus = sysfs.join("devices/virtual/i2c-9");
        let devices = sysfs.join("bus/i2c/devices");
        std::fs::create_dir_all(&devices).unwrap();
        for (bus, name) in [
            (&gpu_bus, "i2c-7"),
            (&smbus_bus, "i2c-0"),
            (&virtual_bus, "i2c-9"),
        ] {
            std::fs::create_dir_all(bus).unwrap();
            symlink(bus, devices.join(name)).unwrap();
        }
        assert_eq!(display_buses(&sysfs), [7]);

        let drm = sysfs.join("class/drm");
        std::fs::create_dir_all(drm.join("card1-DP-1")).unwrap();
        std::fs::create_dir_all(drm.join("card1-HDMI-A-1")).unwrap();
        std::fs::write(drm.join("card1-DP-1/edid"), edid()).unwrap();
        // Not connected: an empty file.
        std::fs::write(drm.join("card1-HDMI-A-1/edid"), b"").unwrap();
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
