//! The desktop adapter on macOS (D60 point 2, D62, D63): starting programs
//! (`open -a` for apps), placing their windows through the Accessibility API,
//! and switching monitor inputs on Apple silicon through the private
//! `IOAVService` functions, looked up at run time. Notifications cannot be
//! held (no public API). Type-checked only: none of it has run.

use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::NonNull;

use objc2_application_services::{AXError, AXIsProcessTrusted, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{CFArray, CFRetained, CFString, CFType, CGPoint, CGSize};
use wsf_core::ddc::{self, DDC_ADDRESS, EDID_ADDRESS, EDID_LEN, Edid, REPLY_DELAY, SET_DELAY};
use wsf_core::desktop::{Area, Desktop, DesktopAbilities, Launched, Monitor, Placed};
use wsf_core::protocol::ScreenInfo;
use wsf_core::{Error, Result};

const QUIET: &str = "macOS has no public interface to turn on a Focus; a Shortcut of your own that sets one can run as a launch action (/usr/bin/shortcuts run \"name\"), when the context switches";
const NO_ACCESS: &str =
    "wsf needs Accessibility in System Settings, Privacy & Security, to place windows";
const TRIES: usize = 3;
const MAX_FRAGMENTS: usize = 256;

pub fn desktop(_home: &Path) -> Box<dyn Desktop> {
    Box::new(MacDesktop)
}

struct MacDesktop;

impl Desktop for MacDesktop {
    fn abilities(&self) -> DesktopAbilities {
        DesktopAbilities {
            launch: None,
            place: None,
            monitors: (!cfg!(target_arch = "aarch64"))
                .then(|| "switching monitor inputs needs a Mac with Apple silicon".into()),
            quiet: Some(QUIET.into()),
        }
    }

    fn launch(&mut self, program: &Path, args: &[String]) -> Result<Launched> {
        let running = pids_of(program);
        if running.as_ref().is_some_and(|pids| !pids.is_empty()) {
            return Ok(Launched::AlreadyRunning);
        }
        let started = match running {
            Some(_) => Launched::Started,
            None => Launched::StartedUnchecked,
        };
        if is_app(program) {
            let status = Command::new("/usr/bin/open")
                .arg("-a")
                .arg(program)
                .args(if args.is_empty() {
                    None
                } else {
                    Some("--args")
                })
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|e| Error::Desktop(format!("cannot run open: {e}")))?;
            return match status.success() {
                true => Ok(started),
                false => Err(Error::Desktop(format!(
                    "open could not start it ({status})"
                ))),
            };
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
        Ok(started)
    }

    fn place(&mut self, program: &Path, screen: &ScreenInfo, area: Area) -> Result<Placed> {
        // SAFETY: a plain query of this process's permission.
        if !unsafe { AXIsProcessTrusted() } {
            return Err(Error::Desktop(NO_ACCESS.into()));
        }
        if !super::screens()?.iter().any(|s| s.same_place(screen)) {
            return Err(Error::Desktop("that screen is not connected now".into()));
        }
        // ponytail: the display's bounds; macOS keeps a window below the menu
        // bar, and the Dock may cover a part (NSScreen's visible frame needs
        // the main thread).
        let (x, y, w, h) = (
            f64::from(screen.x),
            f64::from(screen.y),
            f64::from(screen.width),
            f64::from(screen.height),
        );
        let (x, w) = match area {
            Area::Full => (x, w),
            Area::Left => (x, (w / 2.0).floor()),
            Area::Right => (x + (w / 2.0).floor(), w - (w / 2.0).floor()),
        };
        // A window counts as placed once it moved; a size it refuses (a
        // fixed-size window) is noted.
        let (mut moved, mut not_sized) = (0, 0);
        for pid in pids_of(program).unwrap_or_default() {
            for window in standard_windows(pid)? {
                let position = CGPoint::new(x, y);
                let size = CGSize::new(w, h);
                if set_value(&window, "AXPosition", AXValueType::CGPoint, &position) {
                    moved += 1;
                    if !set_value(&window, "AXSize", AXValueType::CGSize, &size) {
                        not_sized += 1;
                    }
                }
            }
        }
        Ok(match moved {
            0 => Placed::NoWindow,
            windows => Placed::Moved { windows, not_sized },
        })
    }

    fn monitors(&mut self) -> Result<Vec<Monitor>> {
        let found = external_services()?;
        let monitors = found.iter().filter_map(|(service, edid)| {
            let inputs = capabilities(service).map_or_else(Vec::new, |caps| ddc::inputs(&caps));
            let current = current_input(service);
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
        let found = external_services()?;
        let Some((service, _)) = found.iter().find(|(_, edid)| edid.key() == key) else {
            return Err(Error::Desktop(
                "that monitor is not connected to this device now".into(),
            ));
        };
        service.write(&ddc::set_vcp(ddc::VCP_INPUT, value))?;
        std::thread::sleep(SET_DELAY * 2);
        Ok(current_input(service))
    }

    fn set_quiet(&mut self, _on: bool) -> Result<()> {
        Err(Error::Desktop(QUIET.into()))
    }
}

fn is_app(program: &Path) -> bool {
    program
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("app"))
}

/// The processes that run `program`: its executable, or for an app any
/// executable inside its `Contents/MacOS`. `None` for a path that cannot be
/// resolved.
fn pids_of(program: &Path) -> Option<Vec<i32>> {
    let program = std::fs::canonicalize(program).ok()?;
    let inside = program.join("Contents/MacOS");
    let matches = |path: &Path| match is_app(&program) {
        true => path.starts_with(&inside),
        false => path == program,
    };
    let pids = all_pids()
        .into_iter()
        .filter(|pid| pid_path(*pid).is_some_and(|p| matches(&p)));
    Some(pids.collect())
}

fn all_pids() -> Vec<i32> {
    let mut pids = vec![0i32; 8192];
    let size = (pids.len() * size_of::<i32>()) as i32;
    // SAFETY: the buffer holds `size` bytes of pids.
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    pids.truncate(usize::try_from(count).unwrap_or(0).min(pids.len()));
    pids.retain(|pid| *pid > 0);
    pids
}

fn pid_path(pid: i32) -> Option<PathBuf> {
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer holds as many bytes as passed.
    let len = unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    let len = usize::try_from(len).ok().filter(|n| *n > 0)?;
    buffer.truncate(len.min(buffer.len()));
    Some(PathBuf::from(String::from_utf8_lossy(&buffer).into_owned()))
}

unsafe extern "C-unwind" {
    fn AXUIElementCreateApplication(pid: i32) -> Option<NonNull<AXUIElement>>;
}

/// An attribute of an element, if it has one.
fn attribute(element: &AXUIElement, name: &str) -> Option<CFRetained<CFType>> {
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: `value` is a writable pointer; on success it holds a +1
    // reference, which CFRetained takes over.
    let error = unsafe {
        element.copy_attribute_value(&CFString::from_str(name), NonNull::from(&mut value))
    };
    let value = NonNull::new(value.cast_mut()).filter(|_| error == AXError::Success)?;
    // SAFETY: the copy rule: the reference is this caller's to release.
    Some(unsafe { CFRetained::from_raw(value) })
}

/// The app's standard windows (not panels, sheets or dialogs).
fn standard_windows(pid: i32) -> Result<Vec<CFRetained<AXUIElement>>> {
    // SAFETY: creates an element for a pid; a pid that has gone makes its
    // attributes fail later.
    let Some(app) = (unsafe { AXUIElementCreateApplication(pid) }) else {
        return Ok(Vec::new());
    };
    // SAFETY: a +1 reference from a Create function.
    let app = unsafe { CFRetained::from_raw(app) };
    let Some(windows) = attribute(&app, "AXWindows") else {
        return Ok(Vec::new());
    };
    // Another app's data: checked to be an array, and each element to be
    // an element.
    let Ok(windows) = windows.downcast::<CFArray>() else {
        return Ok(Vec::new());
    };
    // SAFETY: an array the Accessibility API made holds CF objects.
    let windows = unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(windows) };
    let standard = (0..windows.len())
        .filter_map(|i| windows.get(i))
        .filter_map(|w| w.downcast::<AXUIElement>().ok())
        .filter(|w| {
            attribute(w, "AXSubrole")
                .and_then(|s| s.downcast::<CFString>().ok())
                .is_some_and(|s| s.to_string() == "AXStandardWindow")
        });
    Ok(standard.collect())
}

fn set_value<T>(window: &AXUIElement, name: &str, kind: AXValueType, value: &T) -> bool {
    // SAFETY: `value` is the structure `kind` names, read during the call.
    let Some(value) = (unsafe { AXValue::new(kind, NonNull::from(value).cast::<c_void>()) }) else {
        return false;
    };
    // SAFETY: plain call with live references.
    let error = unsafe { window.set_attribute_value(&CFString::from_str(name), &value) };
    error == AXError::Success
}

type IoObject = u32;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingServices(main: u32, matching: *mut c_void, found: *mut IoObject) -> i32;
    fn IOIteratorNext(iterator: IoObject) -> IoObject;
    fn IORegistryEntryCreateCFProperty(
        entry: IoObject,
        key: &CFString,
        allocator: *const c_void,
        options: u32,
    ) -> *const CFType;
    fn IOObjectRelease(object: IoObject) -> i32;
}

type CreateWithService = unsafe extern "C" fn(*const c_void, IoObject) -> *const CFType;
type ReadI2c = unsafe extern "C" fn(*const CFType, u32, u32, *mut c_void, u32) -> i32;
type WriteI2c = unsafe extern "C" fn(*const CFType, u32, u32, *const c_void, u32) -> i32;

/// The private IOAVService functions (D63), looked up at run time.
struct Av {
    create: CreateWithService,
    read: ReadI2c,
    write: WriteI2c,
}

fn av() -> Result<Av> {
    let missing = || {
        Error::Desktop("this macOS lacks the IOAVService functions that DDC/CI needs here".into())
    };
    let path = c"/System/Library/Frameworks/IOKit.framework/IOKit";
    // SAFETY: loads a system framework, already loaded by this process.
    let library = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) };
    if library.is_null() {
        return Err(missing());
    }
    let symbol = |name: &CStr| {
        // SAFETY: a lookup in a live library handle.
        let found = unsafe { libc::dlsym(library, name.as_ptr()) };
        (!found.is_null()).then_some(found)
    };
    let (create, read, write) = (
        symbol(c"IOAVServiceCreateWithService").ok_or_else(missing)?,
        symbol(c"IOAVServiceReadI2C").ok_or_else(missing)?,
        symbol(c"IOAVServiceWriteI2C").ok_or_else(missing)?,
    );
    // SAFETY: the signatures m1ddc and MonitorControl declare for them.
    unsafe {
        Ok(Av {
            create: std::mem::transmute::<*mut c_void, CreateWithService>(create),
            read: std::mem::transmute::<*mut c_void, ReadI2c>(read),
            write: std::mem::transmute::<*mut c_void, WriteI2c>(write),
        })
    }
}

/// An external display's AV service.
struct Service {
    av: CFRetained<CFType>,
    read: ReadI2c,
    write: WriteI2c,
}

impl Service {
    fn read(&self, address: u16, offset: u32, len: usize) -> Result<Vec<u8>> {
        let mut bytes = vec![0u8; len];
        // SAFETY: the buffer holds `len` bytes; the service is live.
        let status = unsafe {
            (self.read)(
                CFRetained::as_ptr(&self.av).as_ptr(),
                u32::from(address),
                offset,
                bytes.as_mut_ptr().cast(),
                len as u32,
            )
        };
        match status {
            0 => Ok(bytes),
            _ => Err(Error::Desktop(format!(
                "the monitor did not answer ({status:#x})"
            ))),
        }
    }

    /// A DDC/CI packet from `wsf_core::ddc`, whose first byte (0x51) is
    /// passed as the offset.
    fn write(&self, packet: &[u8]) -> Result<()> {
        let rest = &packet[1..];
        // SAFETY: `rest` is read during the call; the service is live.
        let status = unsafe {
            (self.write)(
                CFRetained::as_ptr(&self.av).as_ptr(),
                u32::from(DDC_ADDRESS),
                u32::from(ddc::SOURCE),
                rest.as_ptr().cast(),
                rest.len() as u32,
            )
        };
        match status {
            0 => Ok(()),
            _ => Err(Error::Desktop(format!(
                "the monitor did not take the request ({status:#x})"
            ))),
        }
    }

    fn ask(&self, packet: &[u8], reply_len: usize) -> Result<Option<Vec<u8>>> {
        self.write(packet)?;
        std::thread::sleep(REPLY_DELAY);
        let bytes = self.read(DDC_ADDRESS, u32::from(ddc::SOURCE), reply_len)?;
        Ok(ddc::reply(&bytes)?.map(<[u8]>::to_vec))
    }
}

/// The `DCPAVServiceProxy` services whose `Location` is `External`, with the
/// EDID each reads at 0x50, one per monitor key.
fn external_services() -> Result<Vec<(Service, Edid)>> {
    let av = av()?;
    let mut iterator: IoObject = 0;
    // SAFETY: the matching dictionary is consumed by the call; `iterator`
    // is a writable object handle, released below.
    let status = unsafe {
        let matching = IOServiceMatching(c"DCPAVServiceProxy".as_ptr());
        IOServiceGetMatchingServices(0, matching, &mut iterator)
    };
    if status != 0 {
        return Err(Error::Desktop(format!(
            "IOKit could not list displays ({status:#x})"
        )));
    }
    let mut found: Vec<(Service, Edid)> = Vec::new();
    let location = CFString::from_str("Location");
    loop {
        // SAFETY: the next object of a live iterator, released below.
        let entry = unsafe { IOIteratorNext(iterator) };
        if entry == 0 {
            break;
        }
        // SAFETY: a +1 property of a live entry, or null.
        let place =
            unsafe { IORegistryEntryCreateCFProperty(entry, &location, std::ptr::null(), 0) };
        let place = NonNull::new(place.cast_mut()).map(|p| {
            // SAFETY: the create rule: this caller releases it.
            unsafe { CFRetained::from_raw(p) }
        });
        let external = place
            .and_then(|p| p.downcast::<CFString>().ok())
            .is_some_and(|p| p.to_string() == "External");
        // SAFETY: a service object of a live entry; +1 or null.
        let created = external.then(|| unsafe { (av.create)(std::ptr::null(), entry) });
        // SAFETY: the entry is released once; the AV service keeps what it needs.
        unsafe { IOObjectRelease(entry) };
        let Some(created) = created.and_then(|c| NonNull::new(c.cast_mut())) else {
            continue;
        };
        let service = Service {
            // SAFETY: the create rule.
            av: unsafe { CFRetained::from_raw(created) },
            read: av.read,
            write: av.write,
        };
        let Ok(edid) = service
            .read(EDID_ADDRESS, 0, EDID_LEN)
            .and_then(|b| Edid::parse(&b))
        else {
            continue;
        };
        if !found.iter().any(|(_, e)| e.key() == edid.key()) {
            found.push((service, edid));
        }
    }
    // SAFETY: the iterator is released once.
    unsafe { IOObjectRelease(iterator) };
    Ok(found)
}

fn current_input(service: &Service) -> Option<u16> {
    (0..TRIES).find_map(|_| {
        let data = service.ask(&ddc::get_vcp(ddc::VCP_INPUT), 12).ok()??;
        ddc::vcp_value(&data, ddc::VCP_INPUT)
            .ok()
            .map(|v| v.current)
    })
}

fn capabilities(service: &Service) -> Option<String> {
    let mut caps = Vec::new();
    for _ in 0..MAX_FRAGMENTS {
        let offset = u16::try_from(caps.len()).ok()?;
        let fragment = (0..TRIES).find_map(|_| {
            let data = service.ask(&ddc::capabilities(offset), 40).ok()??;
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
