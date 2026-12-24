//! Tests against a private headless compositor, which
//! `scripts/linux-wlroots-test.sh` starts with a runtime folder of its own:
//! sway (`WSF_WLROOTS_TESTS=1`) for the wlroots injector and placement, and
//! KWin (`WSF_KWIN_TESTS=1`) for placement. Each opens a small window of its
//! own and checks what it receives or where it ends up. Ignored otherwise;
//! never run against a desktop someone uses.

use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{self, KeyState, WlKeyboard};
use wayland_client::protocol::wl_pointer::{self, Axis, ButtonState, WlPointer};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self, XdgToplevel};
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};
use wsf_core::desktop::{Area, Placed};
use wsf_core::kvm::{Captured, Crossings, InjectEvent, InputInjector as _, Lease, Side};
use wsf_core::protocol::{Button, ScreenInfo};
use wsf_core::video::{Presented, Presenter as _};

use crate::linux_place::{
    GET_TREE, GET_VERSION, RUN_COMMAND, sway_removes_outputs, sway_success, sway_windows,
};

/// What the window saw.
#[derive(Debug, Clone, PartialEq)]
enum Seen {
    Motion(f64, f64),
    Button(u32, bool),
    Axis(Axis, f64),
    Key(u32, bool),
    Modifiers { depressed: u32, locked: u32 },
}

#[derive(Default)]
struct Win {
    _seat: Option<WlSeat>,
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    focused: bool,
    /// Configured and not yet answered with a buffer.
    configure: Option<(i32, i32)>,
    size: (i32, i32),
    mapped: bool,
    seen: Vec<Seen>,
}

impl Dispatch<WlRegistry, GlobalListContents> for Win {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for Win {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(queue, ()));
            }
            if caps.contains(Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(queue, ()));
            }
        }
    }
}

impl Dispatch<WlPointer, ()> for Win {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let seen = match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            }
            | wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => Seen::Motion(surface_x, surface_y),
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(s),
                ..
            } => Seen::Button(button, s == ButtonState::Pressed),
            wl_pointer::Event::Axis {
                axis: WEnum::Value(axis),
                value,
                ..
            } => Seen::Axis(axis, value),
            _ => return,
        };
        state.seen.push(seen);
    }
}

impl Dispatch<WlKeyboard, ()> for Win {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { .. } => state.focused = true,
            wl_keyboard::Event::Leave { .. } => state.focused = false,
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(s),
                ..
            } => state.seen.push(Seen::Key(key, s == KeyState::Pressed)),
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_locked,
                ..
            } => state.seen.push(Seen::Modifiers {
                depressed: mods_depressed,
                locked: mods_locked,
            }),
            _ => {}
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Win {
    fn event(
        _: &mut Self,
        base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<XdgToplevel, ()> for Win {
    fn event(
        state: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            state.size = (width, height);
        }
    }
}

impl Dispatch<XdgSurface, ()> for Win {
    fn event(
        state: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            let side = |v: i32, default| if v > 0 { v.min(MAX_SIDE) } else { default };
            state.configure = Some((side(state.size.0, 640), side(state.size.1, 480)));
        }
    }
}

delegate_noop!(Win: WlCompositor);
delegate_noop!(Win: ignore WlSurface);
delegate_noop!(Win: ignore WlShm);
delegate_noop!(Win: WlShmPool);
delegate_noop!(Win: ignore WlBuffer);

/// Largest side of the window's buffer, which the pool is sized for.
const MAX_SIDE: i32 = 2048;

/// A toplevel with a blank shared-memory buffer that answers every
/// configure with a buffer of the size asked for.
struct TestWindow {
    connection: Connection,
    queue: EventQueue<Win>,
    win: Win,
    surface: WlSurface,
    pool: WlShmPool,
    _xdg: (XdgSurface, XdgToplevel),
}

impl TestWindow {
    fn open() -> TestWindow {
        let connection = Connection::connect_to_env().expect("the private compositor's socket");
        let (globals, queue) = registry_queue_init::<Win>(&connection).unwrap();
        let handle = queue.handle();
        let compositor: WlCompositor = globals.bind(&handle, 4..=5, ()).unwrap();
        let base: XdgWmBase = globals.bind(&handle, 1..=5, ()).unwrap();
        let shm: WlShm = globals.bind(&handle, 1..=1, ()).unwrap();
        let mut win = Win {
            _seat: Some(globals.bind(&handle, 5..=7, ()).unwrap()),
            ..Win::default()
        };
        let size = MAX_SIDE * MAX_SIDE * 4;
        let fd =
            rustix::fs::memfd_create("wsf-test-window", rustix::fs::MemfdFlags::CLOEXEC).unwrap();
        rustix::fs::ftruncate(&fd, size as u64).unwrap();
        let pool = shm.create_pool(fd.as_fd(), size, &handle, ());
        let surface = compositor.create_surface(&handle, ());
        let xdg = base.get_xdg_surface(&surface, &handle, ());
        let toplevel = xdg.get_toplevel(&handle, ());
        toplevel.set_title("wsf test window".into());
        toplevel.set_app_id("wsf-test".into());
        surface.commit();
        let mut window = TestWindow {
            connection,
            queue,
            win: std::mem::take(&mut win),
            surface,
            pool,
            _xdg: (xdg, toplevel),
        };
        window.wait("the window to show", |w| w.mapped);
        window
    }

    /// Handles what arrived, waiting at most 50 ms for it.
    fn pump(&mut self) {
        self.connection.flush().unwrap();
        if let Some(guard) = self.queue.prepare_read() {
            use rustix::event::{PollFd, PollFlags, Timespec, poll};
            let fd = guard.connection_fd();
            let mut fds = [PollFd::new(&fd, PollFlags::IN)];
            let wait = Timespec {
                tv_sec: 0,
                tv_nsec: 50_000_000,
            };
            if poll(&mut fds, Some(&wait)).unwrap() > 0 {
                guard.read().unwrap();
            }
        }
        self.queue.dispatch_pending(&mut self.win).unwrap();
        if let Some((w, h)) = self.win.configure.take() {
            let handle = self.queue.handle();
            let buffer = self
                .pool
                .create_buffer(0, w, h, w * 4, Format::Argb8888, &handle, ());
            self.surface.attach(Some(&buffer), 0, 0);
            self.surface.damage(0, 0, w, h);
            self.surface.commit();
            self.win.mapped = true;
        }
    }

    fn wait(&mut self, what: &str, done: impl Fn(&Win) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(&self.win) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}: {:?}",
                self.win.seen
            );
            self.pump();
        }
    }

    /// Waits until the window saw `expected` after what it saw so far.
    fn expect(&mut self, from: usize, expected: &[Seen]) {
        let what = format!("{expected:?}");
        self.wait(&what, |w| contains_in_order(&w.seen[from..], expected));
    }
}

fn contains_in_order(seen: &[Seen], expected: &[Seen]) -> bool {
    let mut rest = seen.iter();
    expected.iter().all(|e| rest.any(|s| s == e))
}

fn gate(var: &str) -> bool {
    if std::env::var(var).as_deref() == Ok("1") {
        return true;
    }
    eprintln!("skipped: run it through scripts/linux-wlroots-test.sh, which sets {var}=1");
    false
}

fn temp_home(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wsf-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The only output of the private compositor.
fn output() -> ScreenInfo {
    let outputs = super::wayland::outputs().unwrap();
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    outputs[0].screen
}

/// The rectangles a placement should give, as the compositor reports them.
fn areas(screen: &ScreenInfo) -> [(Area, (i64, i64, i64, i64)); 3] {
    let (x, y, w, h) = (
        i64::from(screen.x),
        i64::from(screen.y),
        i64::from(screen.width),
        i64::from(screen.height),
    );
    [
        (Area::Left, (x, y, w / 2, h)),
        (Area::Right, (x + w / 2, y, w - w / 2, h)),
        (Area::Full, (x, y, w, h)),
    ]
}

fn key(usage: u16, down: bool) -> InjectEvent {
    InjectEvent::Key { usage, down }
}

/// An output that sway 1.12 or Hyprland makes for a peer: its place, its pictures, its end, and
/// one that a crash left behind.
#[test]
#[ignore = "needs the private headless sway of scripts/linux-wlroots-test.sh"]
fn wlroots_sway_makes_an_output() {
    use super::extra_output::{Maker, OutputCapture};
    use wsf_core::video::{Capture as _, DisplayMode, VirtualDisplay as _};

    if !gate("WSF_WLROOTS_TESTS") {
        return;
    }
    let home = temp_home("output");
    let screens = || super::screens().unwrap();
    assert_eq!(screens().len(), 1);
    let maker = Maker::find(&home);
    if let Some(socket) = std::env::var_os("SWAYSOCK") {
        let socket = PathBuf::from(socket);
        let version = super::desktop::sway_request(&socket, GET_VERSION, "").unwrap();
        if !sway_removes_outputs(&version) {
            // Older ones crash with it, so they are not asked.
            assert!(maker.is_none());
            println!("no outputs on this sway: {version}");
            return;
        }
    }
    let maker = maker.expect("the compositor makes outputs");
    let mode = DisplayMode {
        width: 1600,
        height: 900,
        refresh_mhz: 60_000,
        scale_milli: 2000,
    };
    let output = maker.make(1, &mode).unwrap();
    let screen = output.screen().unwrap();
    let place = |s: &ScreenInfo| (s.x, s.y, s.width, s.height);
    assert_eq!(place(&screen), (1280, 0, 800, 450));
    assert!(screens().iter().any(|s| place(s) == place(&screen)));

    // Its pictures: what the desktop shows there, then a grey one over it.
    let size = (mode.width, mode.height);
    let mut capture = OutputCapture::open(&output.name, size).unwrap();
    assert_eq!(capture.screen().map(|s| place(&s)), Some(place(&screen)));
    let frame = Duration::from_millis(16);
    let mut shows = |window: Option<&mut super::present::WindowPresenter>, luma: Option<u8>| {
        let mut window = window;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(window) = &mut window {
                window.present(&grey_picture()).unwrap();
            }
            let new = capture.next_frame(frame).unwrap();
            // The middle, where a square picture is.
            let middle = |p: &super::pipewire::Picture| p.0[450 * 1600 + 800];
            let right = |p: &super::pipewire::Picture| {
                luma.is_none_or(|luma| middle(p).abs_diff(luma) <= 1)
            };
            if new.is_some_and(|new| right(&new.frame)) {
                break;
            }
            assert!(Instant::now() < deadline, "no picture with {luma:?}");
        }
    };
    shows(None, None);
    let mut window = super::present::WindowPresenter::open(&screen, "a picture").unwrap();
    shows(Some(&mut window), Some(128));
    drop(window);

    // The user moves it. Only sway is asked: Hyprland takes another command.
    if let Some(socket) = std::env::var_os("SWAYSOCK") {
        let command = format!("output {} position 0 720", output.name);
        let socket = PathBuf::from(socket);
        super::desktop::sway_request(&socket, RUN_COMMAND, &command).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while capture.screen().map(|s| place(&s)) != Some((0, 720, 800, 450)) {
            assert!(Instant::now() < deadline, "{:?}", capture.screen());
            capture.next_frame(frame).unwrap();
        }
    }

    // It ends with its value, and one that was not dropped with the next start.
    drop(output);
    let gone = |what: &str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while screens().len() > 1 {
            assert!(Instant::now() < deadline, "{what}");
        }
    };
    gone("removed");
    assert!(capture.next_frame(frame).is_err() || capture.next_frame(frame).is_err());
    let left = maker.make(1, &mode).unwrap();
    std::mem::forget(left);
    assert_eq!(screens().len(), 2);
    Maker::find(&home).unwrap();
    gone("left behind");
    let _ = std::fs::remove_dir_all(home);
}

fn grey_picture() -> super::present::Picture {
    super::present::Picture {
        nv12: Arc::new(vec![128; 64 * 64 * 3 / 2]),
        width: 64,
        height: 64,
        crop: crate::picture::Area {
            x: 0,
            y: 0,
            width: 64,
            height: 64,
        },
        color: crate::picture::Color {
            matrix: crate::picture::Matrix::Bt709,
            full_range: true,
        },
    }
}

/// A picture of a peer covers the monitor of an X11 session, until its window
/// closes. Drawn on the CPU.
#[test]
#[ignore = "needs the private X server of scripts/linux-wlroots-test.sh"]
fn x11_shows_a_picture() {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};

    if !gate("WSF_X11_TESTS") {
        return;
    }
    let (conn, screen) = x11rb::connect(None).unwrap();
    let root = conn.setup().roots[screen].root;
    let monitor = super::screens().unwrap()[0];
    let (middle, bottom) = (monitor.width as i16 / 2, monitor.height as i16 - 1);
    // Blue, green and red at the upper and the lower edge, between the bars
    // beside a square picture. Colours are rounded on the way.
    let edges = || {
        [(middle, 0), (middle, bottom)].map(|(x, y)| {
            let image = conn.get_image(ImageFormat::Z_PIXMAP, root, x, y, 1, 1, !0);
            let data = image.unwrap().reply().unwrap().data;
            [data[0], data[1], data[2]]
        })
    };
    let before = edges();
    let grey = |c: &[u8; 3]| c.iter().all(|v| (127..=129).contains(v));
    assert!(!before.iter().any(grey), "{before:?}");
    let mut window = super::present::WindowPresenter::open(&monitor, "a picture").unwrap();
    // The window manager has no part in it, so nothing else gets the focus.
    let focus = || conn.get_input_focus().unwrap().reply().unwrap().focus;
    let focused = focus();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !edges().iter().all(grey) {
        assert!(Instant::now() < deadline, "{:?}", edges());
        assert_eq!(window.present(&grey_picture()).unwrap(), Presented::Shown);
        std::thread::sleep(Duration::from_millis(16));
    }
    assert_eq!(focus(), focused);
    drop(window);
    let deadline = Instant::now() + Duration::from_secs(5);
    while edges().iter().any(grey) {
        assert!(Instant::now() < deadline, "the picture stayed");
    }
}

/// The picture of an X11 screen: what is on it, only when it changes, and the
/// pointer.
#[test]
#[ignore = "needs the private X server of scripts/linux-wlroots-test.sh"]
fn x11_captures_the_screen() {
    use wsf_core::video::Capture as _;
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{ConnectionExt as _, CreateWindowAux, WindowClass};
    use x11rb::wrapper::ConnectionExt as _;

    if !gate("WSF_X11_TESTS") {
        return;
    }
    let (conn, screen) = x11rb::connect(None).unwrap();
    let root = conn.setup().roots[screen].root;
    let place = |x, y| {
        conn.warp_pointer(x11rb::NONE, root, 0, 0, 0, 0, x, y)
            .unwrap();
        conn.sync().unwrap();
    };
    place(900, 600);
    let fill = |color| {
        let window = conn.generate_id().unwrap();
        let aux = CreateWindowAux::new()
            .override_redirect(1)
            .background_pixel(color);
        let kind = WindowClass::INPUT_OUTPUT;
        conn.create_window(0, window, root, 100, 200, 300, 100, 0, kind, 0, &aux)
            .unwrap();
        conn.map_window(window).unwrap();
        conn.sync().unwrap();
        window
    };
    let monitor = super::screens().unwrap()[0];
    let size = (monitor.width, monitor.height);
    let mut capture = super::x11_host::ScreenCapture::open(&monitor, size).unwrap();
    let frame = Duration::from_millis(16);
    // Luma, Cb and Cr of a pixel.
    let at = |picture: &super::pipewire::Picture, x: usize, y: usize| {
        let (width, height) = (size.0 as usize, size.1 as usize);
        let chroma = width * height + y / 2 * width + x / 2 * 2;
        [
            picture.0[y * width + x],
            picture.0[chroma],
            picture.0[chroma + 1],
        ]
    };
    let mut until = |what: &str, wanted: &dyn Fn(&super::pipewire::Picture) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let new = capture.next_frame(frame).unwrap();
            if new.is_some_and(|new| wanted(&new.frame)) {
                break;
            }
            assert!(Instant::now() < deadline, "{what}");
        }
    };
    // Red and blue in full range BT.709.
    fill(0xff_0000);
    // The luma of the corners says where it is; chroma is mixed there with that
    // of the neighbours.
    let shows = |p: &_, color: [u8; 3]| {
        let corners = [(100, 200), (399, 299)].map(|(x, y)| at(p, x, y)[0]);
        corners == [color[0]; 2] && at(p, 200, 240) == color
    };
    until("a red window", &|p| shows(p, [54, 99, 255]));
    let window = fill(0x00_00ff);
    until("a blue one over it", &|p| shows(p, [18, 255, 116]));
    // Over the window, whose colour is known.
    place(250, 250);
    until("the pointer", &|p| {
        let near = (240..260).flat_map(|y| (240..260).map(move |x| (x, y)));
        near.into_iter().any(|(x, y)| at(p, x, y) != [18, 255, 116])
    });
    // It stays as it is: no picture, and no sooner than after the time given.
    while capture.next_frame(frame).unwrap().is_some() {}
    let start = Instant::now();
    for _ in 0..5 {
        assert!(capture.next_frame(frame).unwrap().is_none());
    }
    assert!(start.elapsed() >= frame * 5);
    conn.destroy_window(window).unwrap();
    conn.sync().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while capture.next_frame(frame).unwrap().is_none() {
        assert!(Instant::now() < deadline, "the window went unseen");
    }
}

/// A Plasma session closes every window when it ends. The picture goes, and its display comes
/// back with the next session.
#[test]
#[ignore = "needs the private KWin of scripts/linux-wlroots-test.sh"]
fn kwin_closes_a_picture_at_the_end_of_the_session() {
    if !gate("WSF_KWIN_TESTS") {
        return;
    }
    let monitor = super::screens().unwrap()[0];
    let mut window = super::present::WindowPresenter::open(&monitor, "a picture").unwrap();
    let mut show = || {
        std::thread::sleep(Duration::from_millis(16));
        window.present(&grey_picture()).unwrap()
    };
    for _ in 0..10 {
        assert_eq!(show(), Presented::Shown);
    }
    // What Plasma's logout calls. It answers once the windows are gone.
    let mut logout = std::process::Command::new("dbus-send")
        .args(["--session", "--print-reply", "--dest=org.kde.KWin"])
        .args(["/Session", "org.kde.KWin.Session.closeWaylandWindows"])
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let end = loop {
        match show() {
            Presented::Shown => assert!(Instant::now() < deadline, "the window stayed"),
            end => break end,
        }
    };
    assert_eq!(end, Presented::Dismissed { forget: false });
    drop(window);
    assert!(logout.wait().unwrap().success());
}

/// Placement in an X11 session, of a window of this test. It asks for a frame
/// of the window manager, if that makes any.
#[test]
#[ignore = "needs the private X server of scripts/linux-wlroots-test.sh"]
fn x11_places_windows() {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, CreateWindowAux, WindowClass};
    use x11rb::wrapper::ConnectionExt as _;

    if !gate("WSF_X11_TESTS") {
        return;
    }
    let (conn, screen) = x11rb::connect(None).unwrap();
    let root = conn.setup().roots[screen].root;
    let window = conn.generate_id().unwrap();
    let (kind, aux) = (WindowClass::INPUT_OUTPUT, CreateWindowAux::new());
    conn.create_window(0, window, root, 50, 60, 300, 200, 0, kind, 0, &aux)
        .unwrap();
    let atom = |name: &[u8]| {
        let atom = conn.intern_atom(false, name).unwrap();
        atom.reply().unwrap().atom
    };
    let (pid, number) = (atom(b"_NET_WM_PID"), AtomEnum::CARDINAL);
    let replace = x11rb::protocol::xproto::PropMode::REPLACE;
    conn.change_property32(replace, window, pid, number, &[std::process::id()])
        .unwrap();
    // Maximized from the start, so that it has to be restored first.
    let state = [b"VERT", b"HORZ"].map(|way| {
        let name = [b"_NET_WM_STATE_MAXIMIZED_".as_slice(), way].concat();
        atom(&name)
    });
    conn.change_property32(
        replace,
        window,
        atom(b"_NET_WM_STATE"),
        AtomEnum::ATOM,
        &state,
    )
    .unwrap();
    conn.map_window(window).unwrap();
    conn.sync().unwrap();
    let home = temp_home("x11");
    let mut desktop = super::desktop(&home);
    assert_eq!(desktop.abilities().place, None);
    let exe = std::env::current_exe().unwrap();
    let screen = super::screens().unwrap()[0];
    // What the panels leave of the only monitor, once the window manager runs.
    let deadline = Instant::now() + Duration::from_secs(5);
    let work = loop {
        let work = conn.get_property(false, root, atom(b"_NET_WORKAREA"), number, 0, 4);
        let work = work.unwrap().reply().unwrap();
        let work: Vec<u32> = work.value32().map(Iterator::collect).unwrap_or_default();
        if work.len() == 4 {
            break work;
        }
        assert!(Instant::now() < deadline, "no window manager");
        std::thread::sleep(Duration::from_millis(20));
    };
    let free = ScreenInfo {
        x: work[0].cast_signed(),
        y: work[1].cast_signed(),
        width: work[2],
        height: work[3],
        ..screen
    };
    for (area, wanted) in areas(&free) {
        // The window manager may not have seen the window yet.
        let placed = loop {
            match desktop.place(&exe, &screen, area).unwrap() {
                Placed::NoWindow if Instant::now() < deadline => {}
                placed => break placed,
            }
        };
        let moved = Placed::Moved {
            windows: 1,
            not_sized: 0,
        };
        assert_eq!(placed, moved, "{area}");
        let size = conn.get_geometry(window).unwrap().reply().unwrap();
        let at = conn.translate_coordinates(window, root, 0, 0).unwrap();
        let at = at.reply().unwrap();
        let extents = conn
            .get_property(false, window, atom(b"_NET_FRAME_EXTENTS"), number, 0, 4)
            .unwrap();
        let extents = extents.reply().unwrap();
        let extents: Vec<i64> = extents.value32().unwrap().map(i64::from).collect();
        let [left, right, top, bottom] = extents[..] else {
            panic!("no frame extents: {extents:?}");
        };
        let shown = (
            i64::from(at.dst_x) - left,
            i64::from(at.dst_y) - top,
            i64::from(size.width) + left + right,
            i64::from(size.height) + top + bottom,
        );
        assert_eq!(shown, wanted, "{area}, frame {extents:?}");
    }
    let _ = std::fs::remove_dir_all(home);
}

/// The output goes on again, the inhibitor holds off what counts as idle, and
/// how long nobody touched anything is told all the same.
#[test]
#[ignore = "needs the private headless sway of scripts/linux-wlroots-test.sh"]
fn wlroots_sway_wakes_and_stays_awake() {
    use super::wlroots::{ANSWER, bind, open, roundtrip};
    use crate::linux_place::GET_OUTPUTS;
    use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;

    if !gate("WSF_WLROOTS_TESTS") {
        return;
    }
    let until = |what: &str, done: &mut dyn FnMut() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    let awake = super::keep_awake("a test").unwrap();
    // What an idle daemon sees, such as swayidle.
    let (connection, mut queue, mut state) = open().unwrap();
    let notifier = bind::<ExtIdleNotifierV1>(&queue, &state, 1..=2).unwrap();
    let seat = bind::<WlSeat>(&queue, &state, 1..=7).unwrap();
    notifier.get_idle_notification(100, &seat, &queue.handle(), ());
    let mut daemon_idle = || {
        roundtrip(&connection, &mut queue, &mut state, ANSWER).unwrap();
        state.quiet_since.is_some()
    };

    // Our own inhibitor is no input: two devices would keep each other awake
    // for ever.
    let presence = super::Presence::new();
    let quiet = Duration::from_secs(5);
    if notifier.version() >= 2 {
        until("a quiet seat", &mut || {
            presence.idle().is_some_and(|idle| idle >= quiet)
        });
        assert!(!daemon_idle(), "the inhibitor holds nothing off");
        let mut injector = super::wlroots::Wlroots::connect().unwrap().unwrap();
        injector
            .inject(&InjectEvent::MoveTo { x: 30, y: 20 })
            .unwrap();
        until("input", &mut || presence.idle() == Some(Duration::ZERO));
    } else {
        println!("no idle time on this sway: ext-idle-notify version 1");
        assert_eq!(presence.idle(), None);
    }
    drop(awake);
    until("idle", &mut daemon_idle);

    let socket = PathBuf::from(std::env::var_os("SWAYSOCK").unwrap());
    let ask = |kind, text: &str| super::desktop::sway_request(&socket, kind, text).unwrap();
    let on = || ask(GET_OUTPUTS, "")[0]["power"].as_bool().unwrap();
    sway_success(&ask(RUN_COMMAND, "output * power off")).unwrap();
    until("the output to go off", &mut || !on());
    super::wake_display().unwrap();
    until("the output to go on", &mut || on());
}

/// The X server's screen saver ends, and it tells since when nobody touched
/// anything.
#[test]
#[ignore = "needs the private X server of scripts/linux-wlroots-test.sh"]
fn x11_wakes() {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::screensaver::{ConnectionExt as _, State};
    use x11rb::protocol::xproto::{ConnectionExt as _, ScreenSaver};

    if !gate("WSF_X11_TESTS") {
        return;
    }
    let (conn, screen) = x11rb::connect(None).unwrap();
    let root = conn.setup().roots[screen].root;
    let state = || {
        let info = conn.screensaver_query_info(root).unwrap();
        State::from(info.reply().unwrap().state)
    };
    conn.force_screen_saver(ScreenSaver::ACTIVE)
        .unwrap()
        .check()
        .unwrap();
    assert_eq!(state(), State::ON);
    let presence = super::Presence::new();
    std::thread::sleep(Duration::from_millis(50));
    let idle = presence.idle().unwrap();
    assert!(idle >= Duration::from_millis(50), "{idle:?}");
    super::wake_display().unwrap();
    assert_ne!(state(), State::ON);
}

/// Injection through the wlroots devices into a window of this test, then
/// placement of it, on the private sway.
#[test]
#[ignore = "needs the private headless sway of scripts/linux-wlroots-test.sh"]
fn wlroots_sway_injects_and_places() {
    if !gate("WSF_WLROOTS_TESTS") {
        return;
    }
    let mut window = TestWindow::open();
    let screen = output();
    let home = temp_home("wlroots");
    // No portal and no session bus here: the wlroots way.
    let mut injector = super::injector(&home).unwrap();
    assert!(format!("{injector:?}").contains("Wlroots"), "{injector:?}");
    window.wait("the keyboard focus and a pointer", |w| {
        w.focused && w.pointer.is_some()
    });
    let mut inject = |event| injector.inject(&event).unwrap();

    // The window covers the output (no borders): surface = layout position.
    let from = window.win.seen.len();
    inject(InjectEvent::MoveTo { x: 300, y: 200 });
    window.expect(from, &[Seen::Motion(300.0, 200.0)]);
    inject(InjectEvent::Button {
        button: Button::Left,
        down: true,
    });
    inject(InjectEvent::Button {
        button: Button::Left,
        down: false,
    });
    // A notch up, then one to the right: Wayland counts down and right.
    inject(InjectEvent::Scroll { dx: 0, dy: 120 });
    inject(InjectEvent::Scroll { dx: 120, dy: 0 });
    window.expect(
        from,
        &[
            Seen::Button(0x110, true),
            Seen::Button(0x110, false),
            Seen::Axis(Axis::VerticalScroll, -15.0),
            Seen::Axis(Axis::HorizontalScroll, 15.0),
        ],
    );

    const A: u16 = 0x04;
    const C: u16 = 0x06;
    const CAPS_LOCK: u16 = 0x39;
    let (key_a, key_c, key_shift, key_ctrl) = (30, 46, 42, 29);
    let from = window.win.seen.len();
    inject(key(A, true));
    inject(key(A, false));
    inject(key(wsf_core::keymap::LEFT_SHIFT, true));
    inject(key(A, true));
    inject(key(A, false));
    inject(key(wsf_core::keymap::LEFT_SHIFT, false));
    inject(key(wsf_core::keymap::LEFT_CTRL, true));
    inject(key(C, true));
    inject(key(C, false));
    inject(key(wsf_core::keymap::LEFT_CTRL, false));
    inject(key(CAPS_LOCK, true));
    inject(key(CAPS_LOCK, false));
    // A media key (D69) as KEY_PLAYPAUSE.
    inject(key(wsf_core::keymap::PLAY_PAUSE, true));
    inject(key(wsf_core::keymap::PLAY_PAUSE, false));
    let mods = |depressed, locked| Seen::Modifiers { depressed, locked };
    window.expect(
        from,
        &[
            Seen::Key(key_a, true),
            Seen::Key(key_a, false),
            Seen::Key(key_shift, true),
            mods(0x1, 0),
            Seen::Key(key_a, true),
            Seen::Key(key_a, false),
            Seen::Key(key_shift, false),
            mods(0, 0),
            Seen::Key(key_ctrl, true),
            mods(0x4, 0),
            Seen::Key(key_c, true),
            Seen::Key(key_c, false),
            Seen::Key(key_ctrl, false),
            mods(0, 0),
            mods(0, 0x2),
            Seen::Key(164, true),
            Seen::Key(164, false),
        ],
    );
    // A key still down when the injector goes is released.
    let from = window.win.seen.len();
    inject(key(0x05, true));
    drop(injector);
    window.expect(from, &[Seen::Key(48, true), Seen::Key(48, false)]);

    // Placement: floating, at each area of the output, by sway's tree.
    let socket = PathBuf::from(std::env::var_os("SWAYSOCK").unwrap());
    let exe = std::env::current_exe().unwrap();
    let mut desktop = super::desktop(&home);
    assert_eq!(desktop.abilities().place, None);
    let me = std::process::id();
    for (area, rect) in areas(&screen) {
        let placed = desktop.place(&exe, &screen, area).unwrap();
        assert_eq!(
            placed,
            Placed::Moved {
                windows: 1,
                not_sized: 0
            },
            "{area}"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            window.pump();
            let tree = super::desktop::sway_request(&socket, GET_TREE, "").unwrap();
            let ids = sway_windows(&tree, &[me]);
            assert_eq!(ids.len(), 1);
            let now = sway_rect(&tree, ids[0]);
            if now == Some(rect) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{area}: {now:?}, wanted {rect:?}"
            );
        }
    }

    // The only output goes and comes back: pointer motion resumes with no
    // other input in between.
    let mut injector = super::injector(&home).unwrap();
    let sway = |command: &str| {
        let reply = super::desktop::sway_request(&socket, RUN_COMMAND, command).unwrap();
        sway_success(&reply).unwrap();
    };
    sway("output HEADLESS-1 disable");
    let deadline = Instant::now() + Duration::from_secs(5);
    while injector.inject(&InjectEvent::MoveTo { x: 5, y: 5 }).is_ok() {
        assert!(Instant::now() < deadline, "motion without an output");
        window.pump();
    }
    sway("output HEADLESS-1 enable");
    // The injector sends motion again once it has read the new output,
    // with no other event in between. Whether sway then shows it to the
    // window could not be tested: after the output's return the headless
    // sway delivers no pointer events to any client, a new injector's
    // included.
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Err(e) = injector.inject(&InjectEvent::MoveTo { x: 310, y: 210 }) {
        assert!(
            Instant::now() < deadline,
            "no motion after the output came back: {e}"
        );
        window.pump();
    }

    // sway stops answering (SIGSTOP): nothing waits longer than its bound.
    let pid = std::env::var("WSF_SWAY_PID").expect("WSF_SWAY_PID");
    let frozen = Frozen::stop(&pid);
    let start = Instant::now();
    injector
        .inject(&InjectEvent::MoveTo { x: 10, y: 10 })
        .unwrap();
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "inject waited"
    );
    let start = Instant::now();
    let refused = super::wlroots::Wlroots::connect();
    assert!(refused.is_err(), "{refused:?}");
    assert!(start.elapsed() < Duration::from_secs(4), "connect waited");
    assert!(!super::wlroots::available());
    let start = Instant::now();
    assert!(super::screens().is_err(), "screens of a stopped compositor");
    assert!(start.elapsed() < Duration::from_secs(4), "screens waited");
    let start = Instant::now();
    drop(injector);
    assert!(start.elapsed() < Duration::from_secs(4), "drop waited");
    drop(frozen);
    let _ = std::fs::remove_dir_all(home);
}

/// A stopped process, continued when this is dropped (also on a panic).
struct Frozen<'a>(&'a str);

impl<'a> Frozen<'a> {
    fn stop(pid: &'a str) -> Frozen<'a> {
        let signal = |s| std::process::Command::new("kill").args([s, pid]).status();
        assert!(signal("-STOP").unwrap().success());
        Frozen(pid)
    }
}

impl Drop for Frozen<'_> {
    fn drop(&mut self) {
        let _ = std::process::Command::new("kill")
            .args(["-CONT", self.0])
            .status();
    }
}

/// The `rect` of node `id` in sway's tree.
fn sway_rect(tree: &serde_json::Value, id: u64) -> Option<(i64, i64, i64, i64)> {
    let mut stack = vec![tree];
    while let Some(node) = stack.pop() {
        if node["id"].as_u64() == Some(id) {
            let r = &node["rect"];
            return Some((
                r["x"].as_i64()?,
                r["y"].as_i64()?,
                r["width"].as_i64()?,
                r["height"].as_i64()?,
            ));
        }
        for key in ["nodes", "floating_nodes"] {
            stack.extend(node[key].as_array().into_iter().flatten());
        }
    }
    None
}

/// Placement through a KWin script, on a private headless KWin; another
/// script reports where the window is.
#[test]
#[ignore = "needs the private headless KWin of scripts/linux-wlroots-test.sh"]
fn kwin_places_windows() {
    if !gate("WSF_KWIN_TESTS") {
        return;
    }
    let mut window = TestWindow::open();
    let screen = output();
    let home = temp_home("kwin");
    let exe = std::env::current_exe().unwrap();
    let mut desktop = super::desktop(&home);
    assert_eq!(desktop.abilities().place, None);
    let me = std::process::id();
    // What KWin knows of the windows, for the messages below.
    let windows = || {
        super::desktop::kwin_run(|reply| {
            Some(format!(
                "callDBus(\"{reply}\", \"{}\", \"{}\", \"Placed\", workspace.windowList().map(w => [w.pid, w.normalWindow, w.resourceClass].join(\":\")).join(\";\"));\n",
                crate::linux_place::KWIN_REPLY_PATH,
                crate::linux_place::KWIN_REPLY_INTERFACE,
            ))
        })
    };
    window.wait("KWin to list the window", |_| {
        windows().unwrap().contains(&format!("{me}:"))
    });
    for (area, rect) in areas(&screen) {
        let placed = desktop.place(&exe, &screen, area).unwrap();
        let known = windows();
        assert_eq!(
            placed,
            Placed::Moved {
                windows: 1,
                not_sized: 0
            },
            "{area}, me {me}: {known:?}"
        );
        let wanted = format!("{},{},{},{}", rect.0, rect.1, rect.2, rect.3);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            window.pump();
            let now = super::desktop::kwin_run(|reply| {
                Some(format!(
                    "const out = [];\n\
                     for (const w of workspace.windowList()) {{\n\
                     \x20   if (w.pid != {me}) continue;\n\
                     \x20   const g = w.frameGeometry;\n\
                     \x20   out.push([g.x, g.y, g.width, g.height].join(\",\"));\n\
                     }}\n\
                     callDBus(\"{reply}\", \"{}\", \"{}\", \"Placed\", out.join(\";\"));\n",
                    crate::linux_place::KWIN_REPLY_PATH,
                    crate::linux_place::KWIN_REPLY_INTERFACE,
                ))
            })
            .unwrap();
            if now == wanted {
                break;
            }
            assert!(Instant::now() < deadline, "{area}: {now}, wanted {wanted}");
        }
    }
    let _ = std::fs::remove_dir_all(home);
}

/// Takes captured events until one fits, and returns it.
fn await_event(
    events: &mut tokio::sync::mpsc::Receiver<Captured>,
    what: &str,
    fits: impl Fn(&Captured) -> bool,
) -> Captured {
    let start = Instant::now();
    let mut seen = Vec::new();
    while start.elapsed() < Duration::from_secs(5) {
        match events.try_recv() {
            Ok(event) if fits(&event) => return event,
            Ok(event) => seen.push(event),
            Err(_) => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    panic!("{what} did not come; {seen:?} did");
}

/// Control of a peer from sway: over an edge, through the strip there, and
/// over a window that shows the peer's screen. A virtual mouse and keyboard
/// are the user, the test is the core.
#[test]
#[ignore = "needs the private headless sway of scripts/linux-wlroots-test.sh"]
fn wlroots_sway_gives_its_input_away() {
    if !gate("WSF_WLROOTS_TESTS") {
        return;
    }
    let lease = Arc::new(Lease::default());
    let crossings = Arc::new(Mutex::new(Crossings::default()));
    let asked = crossings.clone();
    let asked = move || Some(asked.lock().unwrap().clone());
    let home = temp_home("capture");
    let (capture, mut events) = super::Capture::start(&home, lease.clone(), asked).unwrap();
    assert!(capture.starts_at_edges());
    let mut user = super::wlroots::Wlroots::connect().unwrap().unwrap();
    let user = std::cell::RefCell::new(&mut user);
    let act = |event| user.borrow_mut().inject(&event).unwrap();
    let away = |on: bool, sides: &[Side]| {
        let sides = sides.to_vec();
        *crossings.lock().unwrap() = Crossings { sides, away: on };
    };
    let moved = |to: (i32, i32), swallowed: bool| {
        move |e: &Captured| {
            let Captured::Motion { x, y, suppressed } = *e else {
                return false;
            };
            suppressed == swallowed && (x, y) == to
        }
    };
    let key = |down| Captured::Key { usage: 4, down };

    // Nothing is given away without a peer beyond the edge.
    act(InjectEvent::MoveTo { x: 1279, y: 300 });
    std::thread::sleep(Duration::from_millis(700));
    assert!(events.try_recv().is_err());
    act(InjectEvent::MoveTo { x: 640, y: 300 });
    away(false, &[Side::Right]);
    std::thread::sleep(Duration::from_millis(700));
    act(InjectEvent::MoveTo { x: 1279, y: 300 });
    // The pointer rests on the edge, and moves along it: that is no crossing.
    user.borrow_mut().push(0.0, 5.0);
    std::thread::sleep(Duration::from_millis(300));
    assert!(events.try_recv().is_err());
    user.borrow_mut().push(4.0, 0.0);
    await_event(&mut events, "the crossing", moved((1280, 305), false));
    // The peer accepted.
    away(true, &[Side::Right]);
    lease.renew(Duration::from_secs(60));
    super::warp_cursor(640, 360).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    user.borrow_mut().push(-20.0, 10.0);
    await_event(&mut events, "motion", moved((620, 370), true));
    act(InjectEvent::Key {
        usage: 4,
        down: true,
    });
    for what in ["a key", "it held", "it still held"] {
        await_event(&mut events, what, |e| *e == key(true));
    }
    act(InjectEvent::Key {
        usage: 4,
        down: false,
    });
    await_event(&mut events, "its release", |e| *e == key(false));
    // It comes back, and the desktop has its input again.
    super::warp_cursor(1279, 500).unwrap();
    lease.clear();
    away(false, &[]);
    std::thread::sleep(Duration::from_millis(700));
    while events.try_recv().is_ok() {}
    act(InjectEvent::MoveTo { x: 500, y: 300 });
    act(InjectEvent::Key {
        usage: 4,
        down: true,
    });
    act(InjectEvent::Key {
        usage: 4,
        down: false,
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(events.try_recv().is_err());

    // A picture of the peer over the whole monitor. It is square, so it fills the middle 720
    // of 1280 pixels, and its left edge, at 280, is that of the peer's screen.
    let monitor = super::screens().unwrap()[0];
    let mut window = super::present::WindowPresenter::open(&monitor, "a picture").unwrap();
    let picture = grey_picture();
    let mut show = |times| {
        for _ in 0..times {
            window.present(&picture).unwrap();
            std::thread::sleep(Duration::from_millis(16));
        }
    };
    show(30);
    act(InjectEvent::MoveTo { x: 700, y: 400 });
    show(5);
    await_event(&mut events, "the pointer", moved((746, 400), false));
    lease.unlatch();
    lease.renew(Duration::from_secs(60));
    super::warp_cursor(640, 360).unwrap();
    show(5);
    act(InjectEvent::MoveTo { x: 730, y: 390 });
    show(5);
    // From 746 to 800 on the peer, from the middle.
    await_event(&mut events, "its motion", moved((694, 350), true));
    act(InjectEvent::Key {
        usage: 4,
        down: true,
    });
    show(5);
    await_event(&mut events, "its key", |e| *e == key(true));
    act(InjectEvent::Key {
        usage: 4,
        down: false,
    });
    // The window closes: a peer must not keep the input.
    drop(window);
    await_event(&mut events, "the way out", |e| {
        matches!(
            e,
            Captured::Motion {
                suppressed: true,
                ..
            }
        )
    });
    capture.stop();
}
