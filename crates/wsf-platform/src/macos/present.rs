//! Shows decoded pictures in a panel that covers one monitor, and runs
//! AppKit's loop on the main thread, which AppKit needs.
//!
//! The panel is borderless and never key or main, sits above the menu bar
//! and the Dock on every space, and lets the mouse through, as the Windows
//! window takes no focus and no input. A picture becomes the contents of a
//! layer as it is, an IOSurface, without implicit animations.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, MainThreadBound, run_on_main};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSBackingStoreType,
    NSColor, NSEvent, NSEventModifierFlags, NSEventType, NSPanel, NSScreen, NSStatusWindowLevel,
    NSView, NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGSessionCopyCurrentDictionary;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetIOSurface, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferIOSurfacePropertiesKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSActivityOptions, NSPoint, NSProcessInfo, NSRect, NSString};
use objc2_quartz_core::{CALayer, CATransaction, kCAFilterLinear, kCAFilterNearest};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{Presented, Presenter};
use wsf_core::{Error, Result};

use super::decode::Picture;
use super::encode::{check, failed};
use super::host::find;
use crate::picture::{Area, fit};

/// Whether AppKit's loop runs on the main thread ([`with_app`]).
static APP: AtomicBool = AtomicBool::new(false);

pub fn app_runs() -> bool {
    APP.load(Ordering::SeqCst)
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Box<dyn Fn()>]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopened(&self, app: &NSApplication, _visible: bool) -> bool {
            // macOS has just given this process a Dock icon.
            app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            (self.ivars())();
            false
        }
    }
);

/// Runs `work` on a thread of its own and AppKit's loop on this one, until
/// `work` returns, and returns what it returned. This process becomes an app
/// without a Dock icon or a menu bar. Not on the main thread, or outside a
/// login session (over SSH), `work` just runs here.
///
/// `reopen` runs when macOS opens this process instead of the app whose
/// bundle it is in: it takes any running process of a bundle for its app.
pub fn with_app<T: Send + 'static>(
    reopen: impl Fn() + 'static,
    work: impl FnOnce() -> T + Send + 'static,
) -> T {
    let main = MainThreadMarker::new().filter(|_| CGSessionCopyCurrentDictionary().is_some());
    let Some(mtm) = main else {
        return work();
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let delegate = Delegate::alloc(mtm).set_ivars(Box::new(reopen));
    // SAFETY: `init` of NSObject takes nothing and returns the object.
    let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
    // The app does not keep it alive; this function does.
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // macOS naps apps of which nothing shows, slowing their timers. This one
    // streams displays.
    let _streams = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
        NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
        &NSString::from_str("streams displays and input"),
    );
    APP.store(true, Ordering::SeqCst);
    let worker = std::thread::spawn(move || {
        let _stop = StopApp;
        work()
    });
    app.run();
    APP.store(false, Ordering::SeqCst);
    worker
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// Ends AppKit's loop when dropped, also when the work panics.
struct StopApp;

impl Drop for StopApp {
    fn drop(&mut self) {
        DispatchQueue::main().exec_async(|| {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let app = NSApplication::sharedApplication(mtm);
            app.stop(None);
            // The loop sees the stop after the next event.
            let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                NSEventType::ApplicationDefined,
                NSPoint::new(0.0, 0.0),
                NSEventModifierFlags::empty(),
                0.0,
                0,
                None,
                0,
                0,
                0,
            );
            if let Some(event) = event {
                app.postEvent_atStart(&event, true);
            }
        });
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The panel of one monitor and the layer that shows the pictures. Lives on
/// the main thread.
struct Panel {
    panel: Retained<NSPanel>,
    layer: Retained<CALayer>,
    /// The panel's size in pixels.
    pixels: (u32, u32),
    /// Pixels per point.
    scale: f64,
    /// Kept while it shows, so that VideoToolbox does not reuse it.
    shown: RefCell<Option<Picture>>,
}

impl Panel {
    fn open(mtm: MainThreadMarker, monitor: &ScreenInfo, title: &str) -> Result<Panel> {
        let screens = NSScreen::screens(mtm).to_vec();
        let main = screens
            .first()
            .ok_or_else(|| Error::Video("no screen".into()))?;
        // CoreGraphics, as `ScreenInfo`, counts from the top of the main
        // screen down; AppKit from its bottom up.
        let top = main.frame().size.height;
        let place = |screen: &&Retained<NSScreen>| {
            let NSRect { origin, size } = screen.frame();
            let y = top - origin.y - size.height;
            [origin.x, y, size.width, size.height].map(|v| v.round() as i64)
        };
        let wanted = [monitor.x, monitor.y].map(i64::from);
        let wanted = [
            wanted[0],
            wanted[1],
            monitor.width.into(),
            monitor.height.into(),
        ];
        let screen = screens.iter().find(|s| place(s) == wanted);
        let screen =
            screen.ok_or_else(|| Error::Video("no screen at that place any more".into()))?;
        let frame = screen.frame();
        let scale = screen.backingScaleFactor();
        let in_pixels = |points: f64| (points * scale).round() as u32;
        let pixels = (in_pixels(frame.size.width), in_pixels(frame.size.height));

        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            frame,
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        // SAFETY: `Panel` keeps the only reference and closes the panel when
        // it is dropped.
        unsafe { panel.setReleasedWhenClosed(false) };
        // The frame in the global coordinates of AppKit, whichever screen the
        // panel was made on.
        panel.setFrame_display(frame, false);
        panel.setTitle(&NSString::from_str(title));
        // Above the menu bar (24), its status items (25) and the Dock (20).
        panel.setLevel(NSStatusWindowLevel + 1);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        panel.setIgnoresMouseEvents(true);
        panel.setBecomesKeyOnlyIfNeeded(true);
        // Panels hide when their app is not active, and this one never is.
        panel.setHidesOnDeactivate(false);
        panel.setOpaque(true);
        panel.setHasShadow(false);
        panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
        let black = NSColor::blackColor();
        panel.setBackgroundColor(Some(&black));

        let root = CALayer::new();
        root.setBackgroundColor(Some(&black.CGColor()));
        let layer = CALayer::new();
        layer.setContentsScale(scale);
        layer.setOpaque(true);
        root.addSublayer(&layer);
        let view = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), frame.size),
        );
        // A view that hosts this layer, drawn by nothing else.
        view.setLayer(Some(&root));
        view.setWantsLayer(true);
        panel.setContentView(Some(&view));
        // Shows it without making this app active.
        panel.orderFrontRegardless();
        Ok(Panel {
            panel,
            layer,
            pixels,
            scale,
            shown: RefCell::default(),
        })
    }

    /// One to one with nearest filtering when the picture has the panel's
    /// pixel size, else scaled with linear filtering, aspect kept on black.
    fn show(&self, picture: Picture) {
        let buffer = &picture.0;
        let Some(surface) = CVPixelBufferGetIOSurface(Some(buffer)) else {
            return;
        };
        let size = Area {
            x: 0,
            y: 0,
            width: CVPixelBufferGetWidth(buffer) as u32,
            height: CVPixelBufferGetHeight(buffer) as u32,
        };
        let (width, height) = self.pixels;
        let area = fit(&size, width, height);
        let same_size = (area.width, area.height) == (size.width, size.height);
        // SAFETY: immutable statics of the framework.
        let filter = unsafe {
            match same_size {
                true => kCAFilterNearest,
                false => kCAFilterLinear,
            }
        };
        // Points, from the bottom left.
        let bottom = height - area.y - area.height;
        let [x, y, w, h] =
            [area.x, bottom, area.width, area.height].map(|v| f64::from(v) / self.scale);
        let surface: &CFType = &surface;
        let contents: &AnyObject = surface.as_ref();
        CATransaction::begin();
        // No implicit animation: no cross-fade from the picture before.
        CATransaction::setDisableActions(true);
        // SAFETY: layers take an IOSurface as their contents.
        unsafe { self.layer.setContents(Some(contents)) };
        self.layer
            .setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(w, h)));
        self.layer.setMagnificationFilter(filter);
        self.layer.setMinificationFilter(filter);
        CATransaction::commit();
        self.shown.replace(Some(picture));
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.panel.orderOut(None);
        self.panel.close();
    }
}

/// Shows pictures in a panel that covers one monitor. Pictures go to the
/// main thread without waiting for it; one that waits there is replaced by
/// a newer one.
pub struct PanelPresenter {
    panel: Arc<MainThreadBound<Panel>>,
    /// The newest picture that the main thread has not taken yet.
    waiting: Arc<Mutex<Option<Picture>>>,
    monitor: ScreenInfo,
}

impl PanelPresenter {
    /// Needs AppKit's loop on the main thread ([`app_runs`]); waits for it.
    pub fn open(monitor: &ScreenInfo, title: &str) -> Result<PanelPresenter> {
        let (at, title) = (*monitor, title.to_owned());
        let panel = run_on_main(move |mtm| {
            Panel::open(mtm, &at, &title).map(|panel| MainThreadBound::new(panel, mtm))
        })?;
        Ok(PanelPresenter {
            panel: Arc::new(panel),
            waiting: Arc::default(),
            monitor: *monitor,
        })
    }
}

impl Presenter for PanelPresenter {
    type Frame = Picture;

    fn present(&mut self, picture: &Picture) -> Result<Presented> {
        // AppKit moves the panel of a screen that is gone to another one.
        if find(&self.monitor).is_err() {
            return Ok(Presented::Closed);
        }
        if lock(&self.waiting).replace(picture.clone()).is_some() {
            // A block on the main queue will take it.
            return Ok(Presented::Shown);
        }
        let (panel, waiting) = (self.panel.clone(), self.waiting.clone());
        DispatchQueue::main().exec_async(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            if let Some(picture) = lock(&waiting).take() {
                panel.get(mtm).show(picture);
            }
        });
        Ok(Presented::Shown)
    }
}

/// A BGRA picture in an IOSurface, as VideoToolbox puts them out.
fn bgra(width: u32, height: u32) -> Result<Picture> {
    // SAFETY: immutable statics of the framework.
    let surface = unsafe { kCVPixelBufferIOSurfacePropertiesKey };
    let defaults = CFDictionary::<CFString, CFType>::from_slices(&[], &[]);
    let values: [&CFType; 1] = [&defaults];
    let attributes = CFDictionary::from_slices(&[surface], &values);
    let mut buffer = std::ptr::null_mut();
    // SAFETY: the dictionary has the types that Core Video documents;
    // `buffer` is writable.
    let status = unsafe {
        CVPixelBufferCreate(
            None,
            width as usize,
            height as usize,
            kCVPixelFormatType_32BGRA,
            Some((*attributes).as_ref()),
            std::ptr::NonNull::from(&mut buffer),
        )
    };
    check("making a picture", status)?;
    let buffer = std::ptr::NonNull::new(buffer).ok_or_else(|| failed("making a picture", 0))?;
    // SAFETY: a new object that we own.
    Ok(Picture(unsafe { CFRetained::from_raw(buffer) }))
}

/// Writes `rows` of BGRA bytes, `width` pixels each, into a picture of that
/// size, and a box at `n` steps from the left.
fn fill(buffer: &CVPixelBuffer, rows: &[u8], width: u32, n: u32) -> Result<()> {
    // SAFETY: locks the buffer for writing; unlocked below.
    let status = unsafe { CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags(0)) };
    check("locking a picture", status)?;
    let (base, stride) = (
        CVPixelBufferGetBaseAddress(buffer).cast::<u8>(),
        CVPixelBufferGetBytesPerRow(buffer),
    );
    let (row, height) = (width as usize * 4, CVPixelBufferGetHeight(buffer));
    let fits = !base.is_null() && stride >= row && rows.len() == row * height && width > 96;
    if fits {
        let (left, top) = ((n * 8 % (width - 96)) as usize, height * 2 / 3);
        for (y, source) in rows.chunks_exact(row).enumerate() {
            // SAFETY: the locked buffer has `height` rows `stride` bytes apart,
            // of at least `row` bytes each.
            let out = unsafe { std::slice::from_raw_parts_mut(base.add(y * stride), row) };
            out.copy_from_slice(source);
            if (top..top + 96).contains(&y) {
                for pixel in out[left * 4..][..96 * 4].as_chunks_mut::<4>().0 {
                    // Orange, as in the tests of the encoders.
                    *pixel = [30, 120, 250, 255];
                }
            }
        }
    }
    // SAFETY: unlocks what was locked above.
    unsafe { CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags(0)) };
    match fits {
        true => Ok(()),
        false => Err(Error::Video("a picture of another size".into())),
    }
}

/// Blue-gray, a white square at the top left, and in the middle a
/// checkerboard of single pixels, which shows a scaled picture as uneven.
fn background(width: u32, height: u32) -> Vec<u8> {
    let (middle_x, middle_y) = (width / 2, height / 2);
    let mut rows = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            let checker = x.abs_diff(middle_x) < 128 && y.abs_diff(middle_y) < 128;
            let white = (x < 128 && y < 128) || (checker && (x + y) % 2 == 0);
            let pixel = if white {
                [255; 4]
            } else if checker {
                [0, 0, 0, 255]
            } else {
                [60, 40, 40, 255]
            };
            rows.extend(pixel);
        }
    }
    rows
}

/// Shows generated pictures on `monitor` through the viewer's panel for
/// `seconds`, the first half at `pixels`, the panel's own size, then at
/// 1024x768, and closes the panel. Fails if this process became active or
/// the panel took the keyboard, or if the panel is still there afterwards.
///
/// For `tests/macos_window.rs`: AppKit needs the main thread, which `cargo
/// test` keeps for itself, so this cannot be a unit test.
#[doc(hidden)]
pub fn show_test_pictures(monitor: &ScreenInfo, pixels: (u32, u32), seconds: u32) -> Result<()> {
    const FPS: u32 = 60;
    let unfocused = || {
        run_on_main(|mtm| {
            let app = NSApplication::sharedApplication(mtm);
            !app.isActive() && app.keyWindow().is_none()
        })
    };
    let mut presenter = PanelPresenter::open(monitor, "wsf window test")?;
    let start = Instant::now();
    let half = seconds * FPS / 2;
    for (part, (width, height)) in (0..).zip([pixels, (1024, 768)]) {
        let rows = background(width, height);
        // A picture is written again only after three newer ones.
        let pictures = (0..4).map(|_| bgra(width, height));
        let pictures = pictures.collect::<Result<Vec<_>>>()?;
        for n in 0..half {
            let picture = &pictures[n as usize % pictures.len()];
            fill(&picture.0, &rows, width, n)?;
            if presenter.present(picture)? == Presented::Closed {
                return Err(Error::Video("the panel closed".into()));
            }
            let next = Duration::from_secs(1) * (part * half + n + 1) / FPS;
            std::thread::sleep(next.saturating_sub(start.elapsed()));
        }
        if !unfocused() {
            return Err(Error::Video("this process took the focus".into()));
        }
    }
    drop(presenter);
    let gone = run_on_main(|mtm| {
        let windows = NSApplication::sharedApplication(mtm).windows().to_vec();
        windows.iter().all(|window| !window.isVisible())
    });
    match gone {
        true => Ok(()),
        false => Err(Error::Video("the panel is still there".into())),
    }
}
