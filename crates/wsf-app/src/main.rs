//! `wsf-app`: the tray or menu bar app of Workstation Fabric, a client of
//! `wsf service`, which it starts if none runs.
//!
//! Usage: wsf-app [--home <dir>] [--display <n>] [--tray] [--no-focus] | --version

// Not in tests: without a console a failure would print nothing.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod tray;

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;

use gpui::{App, AppContext, Entity, QuitMode};
use gpui_platform::application;
use wsf_app::bridge::{self, Bridge, FromService, ServiceState};
use wsf_app::i18n;
use wsf_app::model::{self, ServiceView, TrayAction};
use wsf_app::ui::{self, Store, open_main_window};
use wsf_platform::autostart;

use crate::tray::Tray;

const USAGE: &str =
    "usage: wsf-app [--home <dir>] [--display <n>] [--tray] [--no-focus] | --version";

struct Args {
    home: Option<PathBuf>,
    /// Index into the displays GPUI lists.
    display: Option<usize>,
    /// Open the main window at start; off with `--tray`, which sign-in entries pass.
    show: bool,
    /// Open windows without taking the focus.
    no_focus: bool,
}

fn parse_args(mut args: impl Iterator<Item = OsString>) -> Result<Args, String> {
    let mut parsed = Args {
        home: None,
        display: None,
        show: true,
        no_focus: false,
    };
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--home") => parsed.home = Some(args.next().ok_or(USAGE)?.into()),
            Some("--display") => {
                let n = args.next().and_then(|n| n.to_str()?.parse().ok());
                parsed.display = Some(n.ok_or(USAGE)?);
            }
            Some(autostart::TRAY) => parsed.show = false,
            // The default. Older copies pass it on when they start this one after an
            // update.
            Some("--show") => parsed.show = true,
            Some("--no-focus") => parsed.no_focus = true,
            _ => return Err(USAGE.into()),
        }
    }
    Ok(parsed)
}

fn main() -> ExitCode {
    // Before any lock or window: the release checks run it on every package.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--version")
    {
        println!("wsf-app {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let args = match parse_args(std::env::args_os().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let Some(home) = wsf_core::home_dir(args.home.clone()) else {
        eprintln!("cannot find a data directory; pass --home or set WSF_HOME");
        return ExitCode::FAILURE;
    };
    let app_lock = match wsf_core::lock_app(&home) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            // Another app runs for this home: bring its window up instead, but not at sign-in.
            if args.show
                && let Err(e) = bridge::raise_running(&home)
            {
                eprintln!("another wsf-app runs for {}: {e}", home.display());
            }
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("cannot lock {}: {e}", home.join("app.lock").display());
            return ExitCode::FAILURE;
        }
    };
    let (actions, tray_actions) = async_channel::unbounded();
    let app = application().with_quit_mode(QuitMode::Explicit);
    // macOS: opened again from the Dock, Finder or Spotlight without a visible window.
    let reopen = actions.clone();
    app.on_reopen(move |_| {
        let _ = reopen.try_send(TrayAction::Open);
    });
    app.run(move |cx: &mut App| {
        // Not before `run`: macOS takes the first process of the bundle that registers for
        // the app it launched. If that is the service, opening the app again opens the
        // service, which gets a second Dock icon and has no window.
        let (bridge, from_service) = match Bridge::start(home.clone()) {
            Ok(started) => started,
            Err(e) => {
                eprintln!("cannot start the service client: {e}");
                wsf_platform::leave(1)
            }
        };
        ui::bind_keys(cx);
        let store = cx.new(|_| {
            let mut store = Store::new(bridge, args.display, !args.no_focus);
            store.check_start_at_sign_in();
            store.read_microphone();
            store.read_lock_screen();
            store.load_appearance(&home);
            store.follow_system = true;
            store.updater(home, app_lock);
            store
        });
        let tray = Rc::new(RefCell::new(Tray::start(actions)));
        // Without a tray the window is the only way in.
        let show = args.show || tray.borrow().is_none();
        if show {
            open_main_window(&store, cx);
        }

        // Another language reaches the tray at once, not with the service's next news.
        let (mut language, shown) = (i18n::language(), tray.clone());
        cx.observe(&store, move |store, cx| {
            let now = i18n::language();
            if std::mem::replace(&mut language, now) != now
                && let Some(tray) = shown.borrow_mut().as_mut()
            {
                show_in_tray(tray, store.read(cx));
            }
        })
        .detach();

        let events_store = store.clone();
        cx.spawn(async move |cx| {
            // In the tray, the service's first answer can still open the window.
            let mut first = !show;
            while let Ok(msg) = from_service.recv().await {
                let quit = cx.update(|cx| {
                    let mut tray = tray.borrow_mut();
                    service_event(&events_store, tray.as_mut(), msg, &mut first, cx)
                });
                if quit {
                    break;
                }
            }
            drop(tray.take());
            cx.update(|cx| cx.quit());
        })
        .detach();

        cx.spawn(async move |cx| {
            while let Ok(action) = tray_actions.recv().await {
                cx.update(|cx| tray_action(&store, action, cx));
            }
        })
        .detach();
    });
    // The bridge's and GPUI's threads still run.
    wsf_platform::leave(0)
}

/// Handles one message of the bridge; `true`: quit.
fn service_event(
    store: &Entity<Store>,
    tray: Option<&mut Tray>,
    msg: FromService,
    first: &mut bool,
    cx: &mut App,
) -> bool {
    if let FromService::StoppedForUpdate(result) = msg {
        store.update(cx, |s, cx| {
            s.stopped_for_update(result, cx);
            cx.notify();
        });
        return false;
    }
    let open = match &msg {
        FromService::Quit => return true,
        FromService::Raise => true,
        FromService::Prompt(prompt) => prompt.is_some(),
        FromService::Snapshot(s) => *first && s.pairing.prompt.is_some(),
        // Nothing else would tell that the app could not reach the service.
        FromService::State(
            ServiceState::Stopped(_) | ServiceState::Mismatch(_) | ServiceState::KeyProblem(_),
        ) => *first,
        _ => false,
    };
    if matches!(
        msg,
        FromService::Snapshot(_)
            | FromService::State(
                ServiceState::Stopped(_) | ServiceState::Mismatch(_) | ServiceState::KeyProblem(_)
            )
    ) {
        *first = false;
    }
    let menu_changed = matches!(msg, FromService::Snapshot(_) | FromService::State(_));
    store.update(cx, |s, cx| {
        s.apply(msg);
        cx.notify();
    });
    if menu_changed && let Some(tray) = tray {
        show_in_tray(tray, store.read(cx));
    }
    if open {
        open_main_window(store, cx);
    }
    false
}

fn show_in_tray(tray: &mut Tray, store: &Store) {
    let view = match (&store.state, store.live()) {
        (_, Some(snapshot)) => ServiceView::Connected(snapshot),
        (ServiceState::Connecting, None) => ServiceView::Connecting,
        (ServiceState::Mismatch(_), None) => ServiceView::OtherVersion,
        _ => ServiceView::Stopped,
    };
    tray.update(model::tray_menu(view, std::env::consts::OS));
    let (tooltip, dot) = model::tray_status(view);
    tray.set_status(tooltip, dot);
}

fn tray_action(store: &Entity<Store>, action: TrayAction, cx: &mut App) {
    match action {
        TrayAction::Open => open_main_window(store, cx),
        TrayAction::SendFile(peer) => ui::send_files(store, peer, cx),
        TrayAction::Run(command) => store.update(cx, |s, cx| {
            s.run(&command);
            cx.notify();
        }),
        // The window takes the request when it opens, or at once if it is open.
        TrayAction::SaveContext => {
            store.update(cx, |s, cx| {
                s.save_context = true;
                cx.notify();
            });
            open_main_window(store, cx);
        }
        TrayAction::Quit => ui::quit(store, cx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_sign_in_start_stays_in_the_tray() {
        let shows = |args: &[&str]| parse_args(args.iter().map(OsString::from)).map(|a| a.show);
        // The shortcuts and the setup's `/R` pass nothing.
        assert_eq!(shows(&[]), Ok(true));
        let entry = autostart::run_command(std::path::Path::new(r"C:\a b\wsf-app.exe")).unwrap();
        let args = entry.strip_prefix(r#""C:\a b\wsf-app.exe" "#).unwrap();
        assert_eq!(shows(&[args]), Ok(false));
        // 0.2.0 passes its own options to the copy it starts after an update.
        assert_eq!(shows(&["--show", "--no-focus"]), Ok(true));
    }
}
