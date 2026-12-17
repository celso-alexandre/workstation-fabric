//! Virtual displays through the project's own driver. Its interface is
//! `drivers/windows-display/protocol.h`.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
    CM_Get_Device_Interface_ListW, CR_SUCCESS,
};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
    QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, HANDLE, LUID};
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::{GUID, PCWSTR};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{DisplayMode, VirtualDisplay, VirtualDisplayDriver};
use wsf_core::{Error, Result};

const INTERFACE: GUID = GUID::from_u128(0x6e6b2c1b_6d0f_4c35_9b5c_5d3c1e6a7f42);
const PROTOCOL: u32 = 1;
const READ: u32 = 1;
const WRITE: u32 = 2;
const VERSION: u32 = request(0x800, READ);
const ADD: u32 = request(0x801, READ | WRITE);
const REMOVE: u32 = request(0x802, WRITE);
const PING: u32 = request(0x803, WRITE);

/// The driver removes a display after 5 s without a sign of life.
const ALIVE: Duration = Duration::from_secs(1);
/// How long Windows may take to show a new display.
const SHOWN: Duration = Duration::from_secs(5);
const LOOK: Duration = Duration::from_millis(50);

/// A control code for a buffered request to a device of unknown type.
const fn request(function: u32, access: u32) -> u32 {
    0x22 << 16 | access << 14 | function << 2
}

/// An open driver.
struct Device(File);

impl Device {
    fn open() -> Result<Device> {
        let missing = || Error::Unsupported("virtual displays without their driver".into());
        let path = interface().ok_or_else(missing)?;
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let device = Device(file);
        let version = u32::from_le_bytes(device.call(VERSION, &[])?);
        if version != PROTOCOL {
            return Err(Error::Unsupported(format!(
                "virtual displays: the driver speaks version {version} of its protocol, \
                 this program version {PROTOCOL}"
            )));
        }
        Ok(device)
    }

    /// Fails unless the driver answers with exactly `N` bytes.
    fn call<const N: usize>(&self, code: u32, input: &[u8]) -> io::Result<[u8; N]> {
        let (mut output, mut written) = ([0; N], 0);
        // SAFETY: the handle is open, and both buffers are live and have the
        // lengths that are passed.
        unsafe {
            DeviceIoControl(
                HANDLE(self.0.as_raw_handle()),
                code,
                Some(input.as_ptr().cast()),
                input.len() as u32,
                Some(output.as_mut_ptr().cast()),
                N as u32,
                Some(&mut written),
                None,
            )?;
        }
        if written as usize != N {
            return Err(io::Error::other("short answer from the display driver"));
        }
        Ok(output)
    }
}

/// The path of the driver's device, if there is one.
fn interface() -> Option<String> {
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    let mut len = 0;
    // SAFETY: writes to a live local.
    let sized =
        unsafe { CM_Get_Device_Interface_List_SizeW(&mut len, &INTERFACE, PCWSTR::null(), flags) };
    let mut paths = vec![0; len as usize];
    // SAFETY: the list is at most as long as the buffer. One that grew since
    // is an error.
    let listed =
        unsafe { CM_Get_Device_Interface_ListW(&INTERFACE, PCWSTR::null(), &mut paths, flags) };
    if sized != CR_SUCCESS || listed != CR_SUCCESS {
        return None;
    }
    // Each path ends with a zero, the list with another one.
    let path = paths.split(|c| *c == 0).next()?;
    (!path.is_empty()).then(|| String::from_utf16_lossy(path))
}

/// Whether displays can be created.
pub fn available() -> bool {
    match Device::open() {
        Ok(_) => true,
        Err(e) => {
            if interface().is_some() {
                tracing::warn!("{e}");
            }
            false
        }
    }
}

fn add_request(key: u64, mode: &DisplayMode) -> [u8; 24] {
    let mut bytes = [0; 24];
    bytes[..8].copy_from_slice(&key.to_le_bytes());
    bytes[8..12].copy_from_slice(&mode.width.to_le_bytes());
    bytes[12..16].copy_from_slice(&mode.height.to_le_bytes());
    bytes[16..20].copy_from_slice(&mode.refresh_mhz.to_le_bytes());
    bytes
}

/// Where Windows put a display: its adapter and target.
fn added(answer: &[u8; 16]) -> (LUID, u32) {
    let number = |at: usize| {
        let bytes = [answer[at], answer[at + 1], answer[at + 2], answer[at + 3]];
        u32::from_le_bytes(bytes)
    };
    let adapter = LUID {
        LowPart: number(0),
        HighPart: number(4) as i32,
    };
    (adapter, number(8))
}

pub struct Driver;

impl VirtualDisplayDriver for Driver {
    type Display = WindowsDisplay;

    fn create(&mut self, key: u64, mode: &DisplayMode) -> Result<WindowsDisplay> {
        let device = Arc::new(Device::open()?);
        let place = added(&device.call(ADD, &add_request(key, mode))?);
        // From here on dropping it removes the display again.
        let display = WindowsDisplay::keep(device, key, place)?;
        let start = Instant::now();
        loop {
            let shown = display.find();
            match shown {
                Ok((_, screen)) if (screen.width, screen.height) == (mode.width, mode.height) => {
                    return Ok(display);
                }
                _ if start.elapsed() < SHOWN => std::thread::sleep(LOOK),
                Ok((_, screen)) => {
                    return Err(Error::Video(format!(
                        "Windows shows the virtual display with {}x{} instead of {}x{}",
                        screen.width, screen.height, mode.width, mode.height
                    )));
                }
                Err(e) => return Err(e),
            }
        }
    }
}

/// A monitor of the driver. A thread tells the driver once a second that it is
/// still wanted.
pub struct WindowsDisplay {
    device: Arc<Device>,
    key: u64,
    place: (LUID, u32),
    gone: Arc<AtomicBool>,
    thread: Option<(mpsc::Sender<()>, JoinHandle<()>)>,
}

impl WindowsDisplay {
    fn keep(device: Arc<Device>, key: u64, place: (LUID, u32)) -> Result<WindowsDisplay> {
        let mut display = WindowsDisplay {
            device: device.clone(),
            key,
            place,
            gone: Arc::default(),
            thread: None,
        };
        let gone = display.gone.clone();
        let (stop, stopped) = mpsc::channel::<()>();
        let ping = move || {
            while stopped.recv_timeout(ALIVE) == Err(mpsc::RecvTimeoutError::Timeout) {
                if let Err(e) = device.call::<0>(PING, &key.to_le_bytes()) {
                    tracing::debug!("virtual display {key:x} is gone: {e}");
                    gone.store(true, Ordering::Relaxed);
                    break;
                }
            }
        };
        let thread = std::thread::Builder::new().name("wsf-display".into());
        display.thread = Some((stop, thread.spawn(ping)?));
        Ok(display)
    }

    /// What GDI calls the monitor, and where it is.
    pub fn find(&self) -> Result<(String, ScreenInfo)> {
        if self.gone.load(Ordering::Relaxed) {
            return Err(Error::Video("the virtual display was removed".into()));
        }
        let mut paths = active_paths()?.into_iter();
        let path = paths.find(|path| path.target == self.place);
        let mut monitors = super::monitors()?.into_iter();
        path.and_then(|path| monitors.find(|(name, _)| *name == path.name))
            .ok_or_else(|| {
                let how = "press Windows+P and choose Extend";
                Error::Video(format!("Windows does not use the virtual display: {how}"))
            })
    }
}

impl VirtualDisplay for WindowsDisplay {
    fn screen(&self) -> Result<ScreenInfo> {
        Ok(self.find()?.1)
    }
}

impl Drop for WindowsDisplay {
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.thread.take() {
            drop(stop);
            let _ = thread.join();
        }
        // It may be gone already.
        let _ = self.device.call::<0>(REMOVE, &self.key.to_le_bytes());
    }
}

/// A monitor that the desktop uses.
#[derive(Debug)]
pub struct ActivePath {
    /// Its adapter and its number there.
    target: (LUID, u32),
    /// What GDI calls it.
    pub name: String,
    /// As exact as Windows knows it, 60 Hz if it does not.
    pub refresh_mhz: u32,
}

pub fn active_paths() -> Result<Vec<ActivePath>> {
    read_paths().map_err(|e| super::os_error("display configuration", e))
}

fn read_paths() -> windows::core::Result<Vec<ActivePath>> {
    let flags = QDC_ONLY_ACTIVE_PATHS;
    let paths = loop {
        let (mut paths, mut modes) = (0, 0);
        // SAFETY: writes to live locals.
        unsafe { GetDisplayConfigBufferSizes(flags, &mut paths, &mut modes) }.ok()?;
        let mut list = vec![Default::default(); paths as usize];
        let mut details = vec![Default::default(); modes as usize];
        // SAFETY: both arrays have the lengths that are passed.
        let queried = unsafe {
            let (list, details) = (list.as_mut_ptr(), details.as_mut_ptr());
            QueryDisplayConfig(flags, &mut paths, list, &mut modes, details, None)
        };
        // The configuration changed in between.
        if queried == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        queried.ok()?;
        list.truncate(paths as usize);
        break list;
    };
    let named = paths.into_iter().filter_map(|path| {
        let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        source.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        source.header.adapterId = path.sourceInfo.adapterId;
        source.header.id = path.sourceInfo.id;
        // SAFETY: the header starts a live structure of the kind and size that
        // it names.
        let status = unsafe { DisplayConfigGetDeviceInfo((&raw mut source).cast()) };
        let target = path.targetInfo;
        let rate = target.refreshRate;
        let refresh = u64::from(rate.Numerator) * 1000;
        (status == 0).then(|| ActivePath {
            target: (target.adapterId, target.id),
            name: super::device_name(&source.viewGdiDeviceName),
            refresh_mhz: match refresh.checked_div(rate.Denominator.into()) {
                None | Some(0) => 60_000,
                Some(refresh) => u32::try_from(refresh).unwrap_or(u32::MAX),
            },
        })
    });
    Ok(named.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = include_str!("../../../../drivers/windows-display/protocol.h");

    /// The offset of every field of a structure in the header.
    fn fields(structure: &str) -> Vec<(&str, usize)> {
        let start = HEADER.find(&format!("struct {structure}\n")).unwrap();
        let body = &HEADER[start..];
        let body = &body[body.find('{').unwrap() + 1..body.find('}').unwrap()];
        let mut offset = 0;
        let lines = body.lines().map(str::trim);
        let lines = lines.filter(|line| !line.is_empty() && !line.starts_with("//"));
        lines
            .map(|line| {
                let (kind, name) = line.trim_end_matches(';').split_once(' ').unwrap();
                let at = offset;
                offset += match kind {
                    "UINT64" => 8,
                    "UINT32" | "INT32" => 4,
                    other => panic!("{other}"),
                };
                (name, at)
            })
            .collect()
    }

    #[test]
    fn requests_are_what_the_driver_reads() {
        let mode = DisplayMode {
            width: 0x0a0b,
            height: 0x0c0d,
            refresh_mhz: 0x0001_0203,
            scale_milli: 1000,
        };
        let add = add_request(0x1122_3344_5566_7788, &mode);
        for (name, at) in fields("WsfDisplayAdd") {
            let number = |len: usize| {
                let bytes = add[at..at + len].iter().rev();
                bytes.fold(0, |n, byte| n << 8 | u64::from(*byte))
            };
            match name {
                "key" => assert_eq!(number(8), 0x1122_3344_5566_7788),
                "width" => assert_eq!(number(4), 0x0a0b),
                "height" => assert_eq!(number(4), 0x0c0d),
                "refresh_mhz" => assert_eq!(number(4), 0x0001_0203),
                "reserved" => assert_eq!((number(4), at + 4), (0, add.len())),
                other => panic!("{other}"),
            }
        }
        let mut answer = [0; 16];
        for (name, at) in fields("WsfDisplayAdded") {
            let value: i32 = match name {
                "adapter_low" => 5,
                "adapter_high" => -6,
                "target" => 7,
                "reserved" => {
                    assert_eq!(at + 4, answer.len());
                    continue;
                }
                other => panic!("{other}"),
            };
            answer[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        let (adapter, target) = added(&answer);
        assert_eq!((adapter.LowPart, adapter.HighPart, target), (5, -6, 7));
    }

    #[test]
    fn codes_are_those_of_the_driver() {
        let define = |name: &str| {
            let define = format!("#define {name} ");
            let mut lines = HEADER.lines();
            lines.find_map(|line| line.strip_prefix(&define)).unwrap()
        };
        for (name, code) in [
            ("IOCTL_WSF_DISPLAY_VERSION", VERSION),
            ("IOCTL_WSF_DISPLAY_ADD", ADD),
            ("IOCTL_WSF_DISPLAY_REMOVE", REMOVE),
            ("IOCTL_WSF_DISPLAY_PING", PING),
        ] {
            let arguments = define(name);
            let mut access = 0;
            if arguments.contains("FILE_READ_ACCESS") {
                access |= 1 << 14;
            }
            if arguments.contains("FILE_WRITE_ACCESS") {
                access |= 2 << 14;
            }
            let function = arguments.split("0x").nth(1).unwrap().split(',').next();
            let function = u32::from_str_radix(function.unwrap(), 16).unwrap();
            assert!(arguments.contains("FILE_DEVICE_UNKNOWN") && arguments.contains("BUFFERED"));
            assert_eq!(code, 0x22_0000 | access | (function * 4), "{name}");
        }
        assert_eq!(define("WSF_DISPLAY_PROTOCOL"), format!("{PROTOCOL}u"));
        let guid = HEADER.split("{6E6B2C1B-").nth(1).unwrap();
        let guid = guid.split('}').next().unwrap();
        assert_eq!(format!("{INTERFACE:?}"), format!("6E6B2C1B-{guid}"));
    }
}
