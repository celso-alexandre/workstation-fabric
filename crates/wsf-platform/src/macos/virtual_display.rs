//! Creates displays with `CGVirtualDisplay`, classes of CoreGraphics that Apple
//! does not document. Nothing else in this repository uses private API. Apple
//! can change or remove them, so every class and selector, with its argument
//! types, is looked up before the first message; docs/PROGRESS.md lists them.
//! Declarations and behavior: docs/research/virtual-displays.md, section 3.
//!
//! - The mode of a virtual display must never be changed: it could then not be
//!   removed until the process ends.
//! - No termination handler is set: macOS may call it while the process exits.
//! - macOS removes the displays of a process that dies.
//! - For every serial number macOS keeps a color profile in
//!   `/Library/ColorSync/Profiles/Displays`, also after the display is gone.

use std::ffi::CStr;
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, DispatchQueueGlobalPriority, GlobalQueueIdentifier};
use objc2::encode::{EncodeArguments, EncodeReturn};
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
use objc2::{msg_send, sel};
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_core_graphics::{CGDirectDisplayID, CGGetActiveDisplayList, CGGetOnlineDisplayList};
use objc2_foundation::{NSArray, NSString, ns_string};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{DisplayMode, VirtualDisplay, VirtualDisplayDriver};
use wsf_core::{Error, Result};

use super::{display_ids, screen_info};
use crate::macos_state::serial_number;

/// macOS 14 refuses 0. Any other number does.
const VENDOR: u32 = 0x5753;
/// Points per inch of Apple's own monitors.
const DENSITY: f64 = 109.0;

const APPEARS: Duration = Duration::from_secs(5);
/// A display can show up with another size for a moment.
const SETTLES: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(25);

/// The classes, with every selector used here.
struct Api {
    descriptor: &'static AnyClass,
    display: &'static AnyClass,
    settings: &'static AnyClass,
    mode: &'static AnyClass,
    /// The size of a mode is `NSUInteger` instead of `unsigned int`.
    wide: bool,
    /// Only newer versions of macOS have these.
    serial_number: bool,
    rotation: bool,
}

fn class(name: &CStr) -> Result<&'static AnyClass> {
    AnyClass::get(name)
        .ok_or_else(|| Error::Unsupported(format!("virtual displays: no class {name:?}")))
}

fn check<A: EncodeArguments, R: EncodeReturn>(class: &AnyClass, sel: Sel) -> Result<()> {
    class.verify_sel::<A, R>(sel).map_err(|e| {
        Error::Unsupported(format!(
            "virtual displays: {} {sel}: {e}",
            class.name().to_string_lossy()
        ))
    })
}

impl Api {
    fn load() -> Result<Api> {
        type Object = *mut AnyObject;
        let descriptor = class(c"CGVirtualDisplayDescriptor")?;
        check::<(), Object>(descriptor, sel!(init))?;
        check::<(&DispatchQueue,), ()>(descriptor, sel!(setQueue:))?;
        check::<(&NSString,), ()>(descriptor, sel!(setName:))?;
        for primary in [
            sel!(setWhitePoint:),
            sel!(setRedPrimary:),
            sel!(setGreenPrimary:),
            sel!(setBluePrimary:),
        ] {
            check::<(CGPoint,), ()>(descriptor, primary)?;
        }
        for number in [
            sel!(setMaxPixelsWide:),
            sel!(setMaxPixelsHigh:),
            sel!(setSerialNum:),
            sel!(setProductID:),
            sel!(setVendorID:),
        ] {
            check::<(u32,), ()>(descriptor, number)?;
        }
        check::<(CGSize,), ()>(descriptor, sel!(setSizeInMillimeters:))?;

        let display = class(c"CGVirtualDisplay")?;
        check::<(&AnyObject,), Object>(display, sel!(initWithDescriptor:))?;
        check::<(&AnyObject,), Bool>(display, sel!(applySettings:))?;
        check::<(), u32>(display, sel!(displayID))?;

        let settings = class(c"CGVirtualDisplaySettings")?;
        check::<(), Object>(settings, sel!(init))?;
        check::<(u32,), ()>(settings, sel!(setHiDPI:))?;
        check::<(&NSArray,), ()>(settings, sel!(setModes:))?;

        let mode = class(c"CGVirtualDisplayMode")?;
        let init = sel!(initWithWidth:height:refreshRate:);
        let wide = check::<(usize, usize, f64), Object>(mode, init).is_ok();
        if !wide {
            check::<(u32, u32, f64), Object>(mode, init)?;
        }
        Ok(Api {
            descriptor,
            display,
            settings,
            mode,
            wide,
            serial_number: check::<(u32,), ()>(descriptor, sel!(setSerialNumber:)).is_ok(),
            rotation: check::<(u32,), ()>(settings, sel!(setRotation:)).is_ok(),
        })
    }

    fn create(&self, mode: &DisplayMode, scale: u32, serial: u32) -> Result<MacDisplay> {
        autoreleasepool(|_| {
            let descriptor = self.descriptor(mode, scale, serial);
            let settings = self.settings(mode, scale)?;
            // SAFETY: `load` found both methods with these types. `alloc`
            // returns an object for this initializer, which returns nil when it
            // fails and else one that we own.
            let object: Option<Retained<AnyObject>> = unsafe {
                let new: Allocated<AnyObject> = msg_send![self.display, alloc];
                msg_send![new, initWithDescriptor: &*descriptor]
            };
            let refused = |what| Error::Video(format!("macOS refused a virtual display ({what})"));
            let object = object.ok_or_else(|| refused("initWithDescriptor"))?;
            // SAFETY: as above.
            let (applied, id): (bool, u32) = unsafe {
                (
                    msg_send![&*object, applySettings: &*settings],
                    msg_send![&*object, displayID],
                )
            };
            if !applied || id == 0 {
                return Err(refused("applySettings"));
            }
            Ok(MacDisplay {
                _object: object,
                id,
            })
        })
    }

    fn descriptor(&self, mode: &DisplayMode, scale: u32, serial: u32) -> Retained<AnyObject> {
        let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
            DispatchQueueGlobalPriority::High,
        ));
        let millimeters = |pixels: u32| f64::from(pixels) / (DENSITY * f64::from(scale)) * 25.4;
        let size = CGSize::new(millimeters(mode.width), millimeters(mode.height));
        // SAFETY: `load` found these methods with these types; `new` is `alloc`
        // and `init` and returns an object that we own. The setters retain or
        // copy what they get.
        unsafe {
            let descriptor: Retained<AnyObject> = msg_send![self.descriptor, new];
            let d = &*descriptor;
            let () = msg_send![d, setQueue: &*queue];
            let () = msg_send![d, setName: ns_string!("Workstation Fabric")];
            let () = msg_send![d, setWhitePoint: CGPoint::new(0.3125, 0.3291)];
            let () = msg_send![d, setRedPrimary: CGPoint::new(0.6797, 0.3203)];
            let () = msg_send![d, setGreenPrimary: CGPoint::new(0.2559, 0.6983)];
            let () = msg_send![d, setBluePrimary: CGPoint::new(0.1494, 0.0557)];
            let () = msg_send![d, setMaxPixelsWide: mode.width];
            let () = msg_send![d, setMaxPixelsHigh: mode.height];
            let () = msg_send![d, setSizeInMillimeters: size];
            let () = msg_send![d, setSerialNum: serial];
            if self.serial_number {
                let () = msg_send![d, setSerialNumber: serial];
            }
            let () = msg_send![d, setProductID: 1_u32];
            let () = msg_send![d, setVendorID: VENDOR];
            descriptor
        }
    }

    /// One mode: in pixels, or with HiDPI in points of two by two pixels.
    fn settings(&self, mode: &DisplayMode, scale: u32) -> Result<Retained<AnyObject>> {
        let (width, height) = (mode.width / scale, mode.height / scale);
        let refresh = f64::from(mode.refresh_mhz) / 1000.0;
        // SAFETY: as in `descriptor`. `wide` says which of the two types the
        // size has.
        unsafe {
            let new: Allocated<AnyObject> = msg_send![self.mode, alloc];
            let mode: Option<Retained<AnyObject>> = if self.wide {
                let (width, height) = (width as usize, height as usize);
                msg_send![new, initWithWidth: width, height: height, refreshRate: refresh]
            } else {
                msg_send![new, initWithWidth: width, height: height, refreshRate: refresh]
            };
            let mode = mode.ok_or_else(|| Error::Video("macOS refused the display mode".into()))?;
            let settings: Retained<AnyObject> = msg_send![self.settings, new];
            let () = msg_send![&*settings, setHiDPI: scale - 1];
            let () = msg_send![&*settings, setModes: &*NSArray::from_retained_slice(&[mode])];
            if self.rotation {
                let () = msg_send![&*settings, setRotation: 0_u32];
            }
            Ok(settings)
        }
    }
}

/// Whether this macOS has the classes in the shape used here.
pub fn available() -> bool {
    Api::load().inspect_err(|e| tracing::debug!("{e}")).is_ok()
}

pub struct Driver;

/// Exists as long as the object.
pub struct MacDisplay {
    _object: Retained<AnyObject>,
    pub id: CGDirectDisplayID,
}

// SAFETY: after `create` the object is only released, which its atomic
// reference count allows on any thread.
unsafe impl Send for MacDisplay {}

impl VirtualDisplay for MacDisplay {
    /// Also while it sleeps.
    fn screen(&self) -> Result<ScreenInfo> {
        if !display_ids(CGGetOnlineDisplayList)?.contains(&self.id) {
            return Err(Error::Video("macOS removed the virtual display".into()));
        }
        Ok(screen_info(self.id))
    }
}

impl VirtualDisplayDriver for Driver {
    type Display = MacDisplay;

    fn create(&mut self, key: u64, mode: &DisplayMode) -> Result<MacDisplay> {
        let api = Api::load()?;
        let scale = match mode.scale_milli {
            1000 => 1,
            2000 => 2,
            _ => {
                return Err(Error::Unsupported(
                    "a virtual display with that scale".into(),
                ));
            }
        };
        let size = (mode.width / scale, mode.height / scale);
        // macOS remembers the resolution that a monitor was last switched to,
        // also that of this one, and a switch back is a change of its mode.
        for attempt in 0..2 {
            let created = api.create(mode, scale, serial_number(key, mode, attempt))?;
            if appears(created.id, size)? {
                return Ok(created);
            }
            tracing::debug!("virtual display {} has another size", created.id);
        }
        Err(Error::Video(
            "macOS gives the virtual display another resolution".into(),
        ))
    }
}

/// Waits until the display is active; returns whether it has this size.
/// macOS creates displays after the call that asks for them.
fn appears(id: CGDirectDisplayID, size: (u32, u32)) -> Result<bool> {
    let start = Instant::now();
    let mut active_since = None;
    loop {
        // CoreGraphics updates what it knows about displays in a process
        // without an event loop only when asked for the list.
        if display_ids(CGGetActiveDisplayList)?.contains(&id) {
            let screen = screen_info(id);
            if (screen.width, screen.height) == size {
                return Ok(true);
            }
            if active_since.get_or_insert_with(Instant::now).elapsed() >= SETTLES {
                return Ok(false);
            }
        } else if start.elapsed() >= APPEARS {
            return Err(Error::Video(
                "the virtual display does not appear, or mirrors another one (System Settings > Displays)".into(),
            ));
        }
        std::thread::sleep(POLL);
    }
}
