//! `wsf`: command-line front end, background service and test console.

mod clip_notice;
mod commands;
mod help;
mod service;
mod update;

use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use tokio::sync::{broadcast, mpsc};
use wsf_core::audio::{AudioHost, AudioSource, SyntheticAudioHost};
use wsf_core::control::{
    Client, Event, LineKind, OsPermission, Request, Running, Server, ServiceSettings,
};
use wsf_core::kvm::Ownership;
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{
    CameraHost, DisplayHost, DisplayViewer, SyntheticHost, SyntheticViewer, VirtualCamera,
};
use wsf_core::{
    ControlRole, DEFAULT_PORT, DeviceId, DisplayState, Identity, Node, NodeConfig, NodeEvent,
    TrustStore, discovery, lock_home,
};

use crate::commands::{describe_discovered, list, prompt_line};
use crate::service::Service;

/// How often the screen layout is re-read.
const SCREEN_POLL: Duration = Duration::from_secs(2);
/// How often this device looks whether it is in use, for the devices that stay
/// awake together with it.
const PRESENCE_POLL: Duration = Duration::from_secs(5);
/// How often it says so while it is, and tells the OS again that a user is
/// active while such a device is. A third of what one announcement lasts.
const PRESENCE_REPEAT: Duration = Duration::from_secs(20);

#[derive(Parser)]
#[command(name = "wsf", version, about = "Workstation Fabric node")]
struct Cli {
    /// Node home directory. Default: WSF_HOME, else the platform data directory.
    #[arg(long, global = true)]
    home: Option<PathBuf>,
    /// More log output on stderr (-v info, -vv debug, -vvv trace). RUST_LOG overrides.
    #[arg(short, long, action = ArgAction::Count, global = true)]
    verbose: u8,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print this device's ID, name, home and where its key is.
    ///
    /// Creates the identity if missing.
    Id,
    /// Delete this device's identity, to start anew.
    Identity {
        #[command(subcommand)]
        command: IdentityCommand,
    },
    /// Look for devices on the network, without the service.
    Discover {
        #[arg(long, default_value_t = 3)]
        secs: u64,
    },
    /// List paired devices, without the service.
    Peers,
    /// Remove a paired device while no service runs.
    Unpair {
        /// Device ID or a unique prefix of at least 6 characters.
        id: String,
    },
    /// Run in this terminal, with a console.
    ///
    /// Takes the settings from the flags only.
    Run(NodeArgs),
    /// Run in this terminal, for `wsf console` and the app.
    ///
    /// For a service manager; `wsf restart` runs it in the background. Reads
    /// service.json in the home; without it capture is on (Windows and
    /// macOS). The flags can only turn capture on and injection or discovery
    /// off.
    Service(NodeArgs),
    /// Start the service in the background, or start it again.
    ///
    /// Saved settings count from then on. Takes the options of `wsf service`.
    Restart(NodeArgs),
    /// Run a command of the service; `wsf console help` explains each one.
    ///
    /// Waits for how the command ends, and exits with 1 if it failed. Without
    /// a command it opens an interactive console.
    Console {
        /// A console command, for example `status` or `allow <device> clipboard`.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Whether the app starts when you sign in.
    ///
    /// It starts in the tray. Without `on` or `off` this only says whether it
    /// does.
    StartAtSignIn { switch: Option<Switch> },
    /// Install the microphone that call apps can pick to hear another device.
    ///
    /// macOS asks for an administrator. Without `install` or `remove` this
    /// only says whether it is there.
    #[cfg(target_os = "macos")]
    VirtualMicrophone { change: Option<MicrophoneChange> },
    /// Let a device that may control this PC type on its lock screen.
    ///
    /// Installs or removes the Windows service that takes. Needs a terminal of
    /// an administrator; the app's settings do the same.
    #[cfg(windows)]
    LockScreen {
        #[command(subcommand)]
        command: LockScreenCommand,
    },
    /// Look for a newer release and install it.
    ///
    /// Asks before it installs, unless --yes. Stops the background service
    /// while it replaces files; refused while the app is open. Contacts GitHub
    /// only, and only when run.
    Update {
        /// Only report, install nothing.
        #[arg(long)]
        check: bool,
        /// Install without asking.
        #[arg(long)]
        yes: bool,
        /// Print the report as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Switch {
    On,
    Off,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum MicrophoneChange {
    /// Install it, or replace an older one.
    Install,
    Remove,
}

#[cfg(windows)]
#[derive(Subcommand)]
enum LockScreenCommand {
    /// Install the service, or replace an older one.
    Install,
    /// Stop the service and delete it with its files.
    Remove,
    /// Run as the service. Windows does this.
    #[command(hide = true)]
    Serve,
    /// Type for the user with this SID. The service does this.
    #[command(hide = true)]
    Helper { user: String },
}

#[derive(Subcommand)]
enum IdentityCommand {
    /// Delete this device's identity and every pairing, while no node runs;
    /// the next start makes a new identity. Paired devices no longer know
    /// this one and must be paired again. Without --yes it only says what it
    /// would delete.
    Reset {
        #[arg(long)]
        yes: bool,
    },
}

/// The exit code of `wsf run` and `wsf service` when the identity key is
/// lost or cannot be read; the app offers a new identity for it.
const EXIT_KEY: u8 = 3;

#[derive(Args)]
struct NodeArgs {
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,
    /// IP address, or IP address and port, to bind. Default: [::] (dual stack).
    #[arg(long)]
    bind: Option<String>,
    /// Set the device name.
    #[arg(long)]
    name: Option<String>,
    /// Do not advertise or browse over mDNS.
    #[arg(long)]
    no_discovery: bool,
    /// Extra address to try for paired devices (repeatable).
    #[arg(long = "peer-addr")]
    peer_addrs: Vec<SocketAddr>,
    /// Capture the local keyboard and mouse to control peers (Windows
    /// and macOS for now). Without it `wsf run` hooks no local input, and
    /// `wsf service` does what service.json says.
    #[arg(long)]
    kvm: bool,
    /// Never let peers control this device, even with permission.
    #[arg(long)]
    no_inject: bool,
    /// Stream generated pictures and only count those of peers, instead
    /// of real displays and windows. Tests the connection between two
    /// devices that both run with it.
    #[arg(long)]
    test_display: bool,
    /// Send generated tones and only count what peers send, instead of
    /// capturing and playing sound. Tests audio between two devices that
    /// both run with it.
    #[arg(long)]
    test_audio: bool,
}

/// What runs: `file` is service.json for `wsf service`, `None` for `wsf run`.
fn effective(file: Option<ServiceSettings>, args: &NodeArgs) -> ServiceSettings {
    let flags = ServiceSettings {
        kvm: args.kvm,
        inject: !args.no_inject,
        discovery: !args.no_discovery,
        notices: true,
        shared_control: false,
        clipboard_viewing: false,
    };
    let Some(file) = file else { return flags };
    ServiceSettings {
        kvm: file.kvm || flags.kvm,
        inject: file.inject && flags.inject,
        discovery: file.discovery && flags.discovery,
        notices: file.notices,
        shared_control: file.shared_control,
        clipboard_viewing: file.clipboard_viewing,
    }
}

fn main() {
    let cli = Cli::parse();
    let default_filter = match cli.verbose {
        0 => "warn",
        1 => "info",
        2 => "debug",
        _ => "trace",
    };
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| default_filter.into()),
        )
        .init();
    // Showing displays of peers on macOS needs AppKit's loop on the main
    // thread. Only the node's commands start it.
    #[cfg(target_os = "macos")]
    let result = if matches!(cli.command, Command::Run(_) | Command::Service(_)) {
        let home = cli.home.clone();
        wsf_platform::with_app(move || open_app(home.as_deref()), move || on_runtime(cli))
    } else {
        on_runtime(cli)
    };
    // What runs as the system does without the runtime and everything else.
    #[cfg(windows)]
    let result = match &cli.command {
        Command::LockScreen { command } => lock_screen(command),
        _ => on_runtime(cli),
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let result = on_runtime(cli);
    let code = match result {
        Ok(()) => 0,
        // One plain line: the app shows the last line of service.log.
        Err(e) if is_key_problem(&e) => {
            eprintln!("{e}");
            EXIT_KEY
        }
        Err(e) => {
            eprintln!("error: {e:#}");
            1
        }
    };
    // Threads of the runtime and the adapters may still run.
    wsf_platform::leave(code)
}

/// Opens the window of the app beside this program, starting the app if it
/// does not run.
#[cfg(target_os = "macos")]
fn open_app(home: Option<&Path>) {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut app = Command::new(exe.with_file_name("wsf-app"));
    if let Some(home) = home {
        app.arg("--home").arg(home);
    }
    app.stdin(Stdio::null()).process_group(0);
    // It may run as long as this process: wait for it elsewhere.
    std::thread::spawn(move || {
        if let Err(e) = app.status() {
            tracing::warn!("cannot open the app: {e}");
        }
    });
}

#[cfg(windows)]
fn lock_screen(command: &LockScreenCommand) -> Result<()> {
    use wsf_platform::lock_screen::{self, Change};
    const ADMINISTRATOR: &str = "this takes a terminal of an administrator";
    match command {
        LockScreenCommand::Install => {
            lock_screen::apply(Change::Install).context(ADMINISTRATOR)?;
            println!("installed: devices that may control this PC can type on its lock screen");
        }
        LockScreenCommand::Remove => {
            lock_screen::apply(Change::Remove).context(ADMINISTRATOR)?;
            println!("removed: no other device types on the lock screen of this PC");
        }
        LockScreenCommand::Serve => lock_screen::serve()?,
        LockScreenCommand::Helper { user } => lock_screen::helper(user)?,
    }
    Ok(())
}

fn is_key_problem(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref(),
        Some(wsf_core::Error::KeyLost { .. } | wsf_core::Error::KeyUnreadable { .. })
    )
}

fn on_runtime(cli: Cli) -> Result<()> {
    tokio::runtime::Runtime::new()
        .context("cannot start the async runtime")
        .and_then(|rt| {
            let result = rt.block_on(run(cli));
            // An adapter stuck in the OS must not keep the process alive.
            rt.shutdown_background();
            result
        })
}

async fn run(cli: Cli) -> Result<()> {
    let home = wsf_core::home_dir(cli.home)
        .context("cannot find a data directory; pass --home or set WSF_HOME")?;
    match cli.command {
        Command::Id => {
            // Reads where the key is; only a node start moves it.
            let store = key_store(&home);
            let (identity, key) = Identity::load(&home, store.as_deref(), false)?;
            let name = wsf_core::device_name(&home, None)?;
            println!("id    {}", identity.id());
            println!("short {}", identity.id().short());
            println!("name  {name}");
            println!("home  {}", home.display());
            println!("key   {key}");
        }
        Command::Identity {
            command: IdentityCommand::Reset { yes },
        } => reset_identity(&home, yes)?,
        Command::Discover { secs } => {
            let own = std::fs::read(home.join("identity.crt"))
                .ok()
                .map(|cert| DeviceId::from_cert(&cert));
            let trust = TrustStore::load(&home)?;
            let found =
                tokio::task::spawn_blocking(move || discovery::browse(Duration::from_secs(secs)))
                    .await??;
            if found.is_empty() {
                println!("no devices found");
            }
            for mut peer in found {
                peer.paired = trust.contains(peer.id);
                let own = if Some(peer.id) == own {
                    " (this device)"
                } else {
                    ""
                };
                println!("{}{own}", describe_discovered(&peer));
            }
        }
        Command::Peers => {
            let trust = TrustStore::load(&home)?;
            if trust.peers().is_empty() {
                println!("no paired devices");
            }
            for p in trust.peers() {
                println!("{} {} last {}", p.id, p.name, list(&p.addrs));
            }
        }
        Command::Unpair { id } => {
            let _lock = lock_home(&home).map_err(|e| match e {
                wsf_core::Error::AlreadyRunning(_) => {
                    anyhow::anyhow!("{e}; use `wsf console unpair <id>` instead")
                }
                e => e.into(),
            })?;
            let mut trust = TrustStore::load(&home)?;
            let id = trust.resolve_prefix(&id)?;
            trust.remove(id)?;
            println!("unpaired {}", id.short());
        }
        Command::Run(args) => serve(home, effective(None, &args), args, true).await?,
        Command::Service(args) => {
            let file = ServiceSettings::load(&home)?;
            serve(home, effective(Some(file), &args), args, false).await?;
        }
        Command::Restart(_) => restart(&home).await?,
        Command::Console { command } => console_client(&home, &console_line(&command)).await?,
        Command::StartAtSignIn { switch } => start_at_sign_in(switch)?,
        #[cfg(target_os = "macos")]
        Command::VirtualMicrophone { change } => virtual_microphone(change)?,
        #[cfg(windows)]
        Command::LockScreen { .. } => unreachable!("`main` runs it"),
        Command::Update { check, yes, json } => update::run(&home, check, yes, json).await?,
    }
    Ok(())
}

/// How long `wsf restart` waits for the service to answer. The first start may ask for
/// permissions, which takes longer.
const ANSWERS: Duration = Duration::from_secs(30);

/// `wsf restart`: the options after it go to `wsf service` as they are.
async fn restart(home: &Path) -> Result<()> {
    let words = std::env::args_os().skip_while(|word| word != "restart");
    let args: Vec<_> = words.skip(1).collect();
    let (lock, ran) = update::stop_service(home).await?;
    drop(lock);
    let exe = std::env::current_exe().context("cannot find the running wsf")?;
    let mut service = wsf_platform::start_service(&exe, home, &args)?;
    let log = home.join("service.log");
    let begun = Instant::now();
    loop {
        if let Ok(stream) = wsf_platform::ipc::connect(home).await {
            // Of the service just started, or of one that the app started meanwhile.
            Client::connect(stream).await?;
            break;
        }
        if let Some(status) = service.try_wait()? {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            let why = text.lines().rfind(|line| !line.trim().is_empty());
            anyhow::bail!(
                "the service stopped at its start ({status}): {}",
                why.map_or("it did not say why", |why| why
                    .trim_start_matches("error: "))
            );
        }
        if begun.elapsed() >= ANSWERS {
            println!(
                "the service was started but does not answer yet: the system may be asking for a \
                 permission. See {}",
                log.display()
            );
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let done = if ran { "restarted" } else { "started" };
    println!("{done}: the service runs in the background; `wsf console shutdown` stops it");
    Ok(())
}

fn start_at_sign_in(switch: Option<Switch>) -> Result<()> {
    let entry = wsf_platform::autostart::entry_of_app_beside()?;
    if let Some(switch) = switch {
        let set = entry.set(switch == Switch::On);
        set.with_context(|| format!("cannot change {}", entry.location()))?;
    }
    let on = entry.is_set();
    let on = on.with_context(|| format!("cannot read {}", entry.location()))?;
    println!(
        "the app {} when you sign in",
        if on {
            "starts in the tray"
        } else {
            "does not start"
        }
    );
    Ok(())
}

#[cfg(target_os = "macos")]
fn virtual_microphone(change: Option<MicrophoneChange>) -> Result<()> {
    use wsf_platform::mac_microphone::{self as plugin, Change};
    let carried = std::env::current_exe().ok();
    let carried = carried.and_then(|exe| plugin::bundled(&exe));
    let bundled = carried.as_deref().and_then(plugin::version);
    let offers = plugin::offers(
        bundled.as_deref(),
        plugin::version(&plugin::installed()).as_deref(),
    );
    let change = match change {
        Some(MicrophoneChange::Remove) => {
            offers.contains(&Change::Remove).then_some(Change::Remove)
        }
        Some(MicrophoneChange::Install) => {
            let mut fits = offers.iter().copied();
            let found = fits.find(|c| matches!(c, Change::Install | Change::Update));
            if found.is_none() && bundled.is_none() {
                anyhow::bail!("only the wsf inside Workstation Fabric.app carries it");
            }
            found
        }
        None => None,
    };
    if let Some(change) = change {
        plugin::run(change, carried.as_deref()).map_err(anyhow::Error::msg)?;
    }
    match plugin::version(&plugin::installed()) {
        Some(version) => println!("the virtual microphone is installed ({version})"),
        None => println!("the virtual microphone is not installed"),
    }
    Ok(())
}

/// The OS credential store for the identity key. `WSF_KEY_STORE=file` keeps
/// the key in its file: the tests that start `wsf` set it, so that they never
/// touch the keychain or the Secret Service of whoever runs them.
fn key_store(home: &Path) -> Option<Box<dyn wsf_core::identity::KeyStore>> {
    if std::env::var_os("WSF_KEY_STORE").is_some_and(|v| v == "file") {
        return None;
    }
    wsf_platform::key_store(home)
}

/// `wsf identity reset`: refused while a node runs on the home.
fn reset_identity(home: &Path, yes: bool) -> Result<()> {
    let _lock = lock_home(home).map_err(|e| match e {
        wsf_core::Error::AlreadyRunning(_) => {
            anyhow::anyhow!("{e}; stop it first, for example with `wsf console shutdown`")
        }
        e => e.into(),
    })?;
    if !yes {
        println!(
            "this deletes this device's identity key (also from the OS credential store), \
             identity.crt and peers.json in {}; the next start makes a new identity, and \
             every paired device must be paired again. Run it with --yes to do it.",
            home.display()
        );
        return Ok(());
    }
    let store = key_store(home);
    Identity::reset(home, store.as_deref())?;
    println!("deleted this device's identity and its pairings; the next start makes a new one");
    Ok(())
}

/// Runs the node with the control channel until `shutdown`, Ctrl+C, or with
/// `console` the console's `quit`.
async fn serve(
    home: PathBuf,
    settings: ServiceSettings,
    args: NodeArgs,
    console: bool,
) -> Result<()> {
    // Fail before any permission dialog if a node already runs on
    // this home. Node::start takes the lock for real below.
    drop(lock_home(&home)?);
    let permissions = report_permissions();
    let injector = if settings.inject {
        wsf_platform::injector(&home)
            .inspect_err(|e| println!("peers cannot control this device: {e}"))
            .ok()
    } else {
        None
    };
    let (display_host, display_viewer) = display_adapters(&home, args.test_display);
    let clipboard = wsf_platform::clipboard()
        .inspect_err(|e| println!("the clipboard cannot be shared: {e}"))
        .ok();
    let audio_host = audio_host(args.test_audio);
    let (camera_host, virtual_camera) = camera_adapters();
    let mut running = Running {
        capture: false,
        inject: injector.is_some(),
        display_host: display_host.is_some(),
        display_viewer: display_viewer.is_some(),
        clipboard: clipboard.is_some(),
        discovery: settings.discovery,
        audio: audio_host.is_some(),
        camera: camera_host.is_some(),
    };
    let displays = running.display_host || running.display_viewer;
    let needs_screens = settings.kvm || running.inject || displays;
    let cfg = NodeConfig {
        bind: bind_addr(args.bind.as_deref(), args.port)?,
        device_name: args.name,
        shared_control: settings.shared_control,
        clipboard_viewing: settings.clipboard_viewing,
        discovery: settings.discovery,
        manual_addrs: args.peer_addrs,
        injector,
        display_host,
        display_viewer,
        camera_host,
        virtual_camera,
        clipboard,
        audio_host,
        // Touches nothing until an action runs or `monitors` asks.
        desktop: Some(wsf_platform::desktop(&home)),
        key_store: key_store(&home),
        disk: Arc::new(wsf_platform::files::Disk),
        default_folder: wsf_platform::files::downloads_dir(),
        ..NodeConfig::new(home.clone())
    };
    let node = Arc::new(Node::start(cfg).await?);
    // The node holds the home lock now, so a socket left there is stale.
    let listener = wsf_platform::ipc::listen(&home).context("cannot open the control channel")?;
    let capture = if settings.kvm {
        start_capture(&home, &node)
    } else {
        None
    };
    running.capture = capture.is_some();
    let svc = Service::new(node.clone(), home.clone(), settings, running, permissions);
    let events = svc.subscribe();
    let forward = tokio::spawn(svc.clone().forward_node_events(node.subscribe()));
    let poll = needs_screens.then(|| tokio::spawn(poll_screens(svc.clone(), args.test_display)));
    let awake = tokio::spawn(keep_awake(svc.clone()));
    let wake = tokio::spawn(wake_display(svc.clone(), node.subscribe()));
    let notices = settings
        .notices
        .then(|| tokio::spawn(clip_notice::show(node.clone(), node.subscribe(), home)));
    let addresses = tokio::spawn(learn_addresses(node.clone(), node.subscribe()));
    let control = tokio::spawn(accept_clients(listener, svc.clone()));
    println!("listening {}", node.local_addr());
    println!("id {} {}", node.id(), node.name());
    if console {
        println!("type `help` for commands");
        run_console(&svc, events).await;
    } else {
        drop(events);
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = svc.stopped() => {}
        }
    }
    println!("shutting down");
    // Dropping the listener removes the socket before the lock goes.
    control.abort();
    let _ = control.await;
    svc.drop_prompt();
    node.shutdown().await;
    println!("stopped");
    forward.abort();
    awake.abort();
    wake.abort();
    if let Some(notices) = notices {
        notices.abort();
    }
    addresses.abort();
    if let Some(poll) = poll {
        poll.abort();
    }
    if let Some(capture) = capture {
        let dropped = capture.stop();
        if dropped > 0 {
            println!("input capture dropped {dropped} events (queue full)");
        }
    }
    Ok(())
}

async fn accept_clients(mut listener: wsf_platform::ipc::Listener, svc: Service) {
    let server = Server::new(Arc::new(svc.clone()));
    loop {
        match listener.accept().await {
            Ok(stream) => server.accept(stream),
            Err(e) => {
                svc.line(LineKind::Other, format!("the control channel stopped: {e}"));
                return;
            }
        }
    }
}

fn is_yes(line: &str) -> bool {
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// Prints an event as the console shows it and tracks the pending prompt.
fn show_event(event: &Event, pending: &mut Option<u64>) {
    match event {
        Event::Line(line) => println!("{}", line.text),
        Event::Pairing { prompt: Some(p) } => {
            println!("{}", prompt_line(p));
            // A newer request replaces an unanswered one, which is rejected.
            *pending = Some(p.id);
        }
        Event::Pairing { prompt: None } => *pending = None,
        Event::Changed | Event::Raise => {}
    }
}

/// Standard input, line by line, on a plain thread so a blocked read never
/// delays shutdown. The channel closes at the end of input.
fn stdin_lines() -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel(16);
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if tx.blocking_send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// The console of `wsf run`. End of input leaves the node running until
/// Ctrl+C.
async fn run_console(svc: &Service, mut events: broadcast::Receiver<Event>) {
    let mut input = stdin_lines();
    let mut pending: Option<u64> = None;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            () = svc.stopped() => break,
            Some(line) = input.recv() => {
                if let Some(id) = pending.take() {
                    if let Err(e) = svc.answer(id, is_yes(&line)) {
                        println!("error: {e}");
                    }
                    continue;
                }
                match line.trim() {
                    "quit" | "exit" | "shutdown" => break,
                    line => match svc.run_line(line).await {
                        Ok(ran) => print!("{}", ran.text),
                        Err(e) => println!("error: {e:#}"),
                    },
                }
            }
            event = events.recv() => match event {
                Ok(event) => show_event(&event, &mut pending),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
}

/// The console line of the words that the terminal passed on. One that held spaces was in quotes
/// there, so it is again; a single one is a whole line.
fn console_line(words: &[String]) -> String {
    if let [line] = words {
        return line.clone();
    }
    let quoted =
        words.iter().map(
            |word| match word.contains(char::is_whitespace) && !word.contains('"') {
                true => format!("\"{word}\""),
                false => word.clone(),
            },
        );
    quoted.collect::<Vec<_>>().join(" ")
}

/// `wsf console`: one command line, or an interactive console without one.
async fn console_client(home: &Path, line: &str) -> Result<()> {
    let words: Vec<&str> = line.split_whitespace().collect();
    if let ["help", what @ ..] = words.as_slice() {
        print!("{}", help::text(what)?);
        return Ok(());
    }
    let stream = wsf_platform::ipc::connect(home).await.map_err(|e| {
        if matches!(
            e.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
        ) {
            anyhow::anyhow!(
                "no service runs for {}; start it with `wsf restart` or the app",
                home.display()
            )
        } else {
            anyhow::Error::new(e).context("cannot reach the service")
        }
    })?;
    let mut client = Client::connect(stream).await?;
    match line.trim() {
        "" => {}
        "quit" | "exit" => return Ok(()),
        "shutdown" => {
            client.shutdown().await?;
            println!("the service is stopping");
            return Ok(());
        }
        line => {
            let pairs = matches!(words[0], "pair" | "accept");
            if pairs {
                client.request(Request::Subscribe).await?;
            }
            print!("{}", client.run(line).await?);
            io::stdout().flush()?;
            if pairs {
                return finish_pairing(&mut client).await;
            }
            let end = client.wait().await?;
            if !end.is_empty() {
                println!("{end}");
            }
            return Ok(());
        }
    }
    let snapshot = client.snapshot().await?;
    client.request(Request::Subscribe).await?;
    let device = &snapshot.device;
    println!(
        "connected to {} {} ({})",
        device.short, device.name, device.listen
    );
    println!("type `help` for commands, `quit` to leave, `shutdown` to stop the service");
    let mut pending = None;
    if let Some(p) = snapshot.pairing.prompt {
        show_event(&Event::Pairing { prompt: Some(p) }, &mut pending);
    }
    let mut input = stdin_lines();
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            line = input.recv() => {
                let Some(line) = line else { break };
                let request = match (pending.take(), line.trim()) {
                    (Some(prompt), _) => Request::PairAnswer { prompt, accept: is_yes(&line) },
                    (None, "") => continue,
                    (None, "quit" | "exit") => break,
                    (None, "shutdown") => {
                        client.shutdown().await?;
                        println!("the service is stopping");
                        break;
                    }
                    (None, line) => Request::Run { line: line.to_string() },
                };
                match client.request(request).await {
                    Ok(wsf_core::control::Reply::Text(text)) => print!("{text}"),
                    Ok(_) => {}
                    Err(wsf_core::Error::Service(e)) => println!("error: {e}"),
                    Err(e) => return Err(e.into()),
                }
            }
            event = client.next_event() => show_event(&event?, &mut pending),
        }
    }
    Ok(())
}

/// How long two devices may take to connect once they are paired.
const CONNECTED: Duration = Duration::from_secs(10);

/// Shows the code of the pairing that this client asked for, asks whether it matches, and waits
/// for the end, and for the connection, which the next command may need. No answer is a no.
async fn finish_pairing(client: &mut Client<wsf_platform::ipc::ClientStream>) -> Result<()> {
    let mut pending = None;
    let mut peer = None;
    let mut input: Option<mpsc::Receiver<String>> = None;
    loop {
        let answer = async {
            match &mut input {
                Some(lines) => lines.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            answer = answer, if pending.is_some() => {
                let accept = answer.is_some_and(|line| is_yes(&line));
                if let Some(prompt) = pending.take() {
                    client.request(Request::PairAnswer { prompt, accept }).await?;
                }
            }
            event = client.next_event() => {
                let event = event?;
                if pairing_ended(&event)? {
                    break;
                }
                if let Event::Pairing { prompt } = event {
                    if let Some(p) = &prompt {
                        peer = Some(p.peer);
                        println!("{}", prompt_line(p));
                        input.get_or_insert_with(stdin_lines);
                    }
                    pending = prompt.map(|p| p.id);
                }
            }
        }
    }
    let begun = Instant::now();
    while begun.elapsed() < CONNECTED {
        let peers = client.snapshot().await?.peers;
        let mut peers = peers.iter().filter(|p| Some(p.peer.id) == peer);
        if peers.any(|p| p.session.is_some()) {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("not connected yet; `peers` says when it is");
    Ok(())
}

/// Whether `event` is the line that says how a pairing ended; an error if it failed.
fn pairing_ended(event: &Event) -> Result<bool> {
    let Event::Line(line) = event else {
        return Ok(false);
    };
    let text = line.text.as_str();
    if line.kind != LineKind::Pairing || !text.starts_with("pairing ") {
        return Ok(false);
    }
    if text.starts_with("pairing succeeded") {
        println!("{text}");
        return Ok(true);
    }
    anyhow::ensure!(text.starts_with("pairing window"), "{text}");
    Ok(false)
}

/// Why this OS offers no system audio where it does not (D50).
const NO_SYSTEM_AUDIO: &str = if cfg!(windows) {
    "it needs Windows build 20348 or later, such as Windows 11"
} else if cfg!(target_os = "macos") {
    "it needs macOS 14.2 or later"
} else {
    "this OS's audio adapter does not capture it"
};

/// The audio host, with a line for what it cannot do. Nothing is opened yet:
/// devices open when a stream starts.
fn audio_host(test: bool) -> Option<Box<dyn AudioHost>> {
    if test {
        println!("test audio: generated tones, nothing is recorded or played");
        return Some(Box::new(SyntheticAudioHost::default()));
    }
    let host = wsf_platform::audio_host()
        .inspect_err(|e| println!("peers cannot hear this device and it cannot play theirs: {e}"))
        .ok()?;
    if !host.sources().contains(&AudioSource::System) {
        println!("peers cannot hear this device's sound: {NO_SYSTEM_AUDIO}");
    }
    Some(host)
}

type DisplayAdapters = (Option<Box<dyn DisplayHost>>, Option<Box<dyn DisplayViewer>>);

/// The two ends of display streaming, or a line for each that is missing.
fn display_adapters(home: &Path, test: bool) -> DisplayAdapters {
    if test {
        println!("test displays: generated pictures, nothing of this screen is sent or shown");
        return (
            Some(Box::new(SyntheticHost::default())),
            Some(Box::new(SyntheticViewer::default())),
        );
    }
    let host = wsf_platform::display_host(home)
        .inspect_err(|e| println!("peers cannot view or extend this device: {e}"));
    let viewer = wsf_platform::display_viewer()
        .inspect_err(|e| println!("this device cannot show displays of peers: {e}"));
    (host.ok(), viewer.ok())
}

type CameraAdapters = (Option<Box<dyn CameraHost>>, Option<Box<dyn VirtualCamera>>);

/// The two ends of sharing a camera, or a line for each that is missing. The
/// real ones also with `--test-display`: they do nothing until a camera is
/// used.
fn camera_adapters() -> CameraAdapters {
    let host = wsf_platform::camera_host()
        .inspect_err(|e| println!("peers cannot use this device's camera: {e}"));
    let camera = wsf_platform::virtual_camera()
        .inspect_err(|e| println!("this device cannot use cameras of peers: {e}"));
    (host.ok(), camera.ok())
}

/// Announces this device's screens and re-reads them periodically. `test`: a
/// device without a screen gets a made-up one.
// ponytail: polling; a display-change notification if the delay matters.
async fn poll_screens(svc: Service, test: bool) {
    let mut tick = tokio::time::interval(SCREEN_POLL);
    loop {
        tick.tick().await;
        let problem = match wsf_platform::screens() {
            // macOS may list no screen while its displays sleep. The last known
            // ones stay, so that the pointer can still cross and wake them.
            Ok(screens) if screens.is_empty() && !test && !svc.node.screens().0.is_empty() => {
                continue;
            }
            Ok(screens) if !screens.is_empty() || !test => {
                svc.node.set_local_screens(screens.clone());
                // Asking the viewer can wait for a window that opens.
                let node = svc.node.clone();
                let modes = tokio::task::spawn_blocking(move || {
                    let mode = |screen| (screen, node.native_mode(&screen));
                    screens.into_iter().map(mode).collect()
                });
                if let Ok(modes) = modes.await {
                    svc.set_native_modes(modes);
                }
                continue;
            }
            Ok(_) => "no screen".to_string(),
            Err(e) => e.to_string(),
        };
        let line = |text: String| svc.line(LineKind::Displays, text);
        line(format!("cannot read the screen layout: {problem}"));
        if test {
            line("using a made-up screen of 1920x1080".into());
            svc.node.set_local_screens(vec![ScreenInfo {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                scale_milli: 1000,
                primary: true,
            }]);
        }
        return;
    }
}

/// Remembers the hardware address of each peer that connects, so that its computer can be
/// started later.
async fn learn_addresses(node: Arc<Node>, mut events: broadcast::Receiver<NodeEvent>) {
    loop {
        for peer in node.peers() {
            let Some(IpAddr::V4(ip)) = peer.session.map(|s| s.addr.ip()) else {
                continue;
            };
            let found = tokio::task::spawn_blocking(move || wsf_platform::hardware_address(ip));
            if let Ok(Some(mac)) = found.await
                && let Err(e) = node.set_wol_mac(peer.peer.id, mac)
            {
                tracing::warn!("cannot keep a hardware address: {e}");
            }
        }
        loop {
            match events.recv().await {
                Ok(NodeEvent::Connected { .. }) => break,
                Err(broadcast::error::RecvError::Closed) => return,
                _ => {}
            }
        }
    }
}

/// Turns the display on when a peer takes control of this device or its user
/// asks for it, one at a time.
async fn wake_display(svc: Service, mut events: broadcast::Receiver<NodeEvent>) {
    let mut waking: Option<tokio::task::JoinHandle<()>> = None;
    let warned = Arc::new(AtomicBool::new(false));
    loop {
        match events.recv().await {
            Ok(
                NodeEvent::WakeRequested { .. }
                | NodeEvent::ControlStarted {
                    role: ControlRole::Controlled,
                    ..
                },
            ) => {}
            Err(broadcast::error::RecvError::Closed) => return,
            _ => continue,
        }
        if waking.as_ref().is_some_and(|w| !w.is_finished()) {
            continue;
        }
        let (svc, warned) = (svc.clone(), warned.clone());
        waking = Some(tokio::task::spawn_blocking(move || {
            svc.node.note_own_input();
            if let Err(e) = wsf_platform::wake_display()
                && !warned.swap(true, Ordering::Relaxed)
            {
                svc.line(
                    LineKind::Displays,
                    format!("cannot turn the display on: {e}"),
                );
            }
        }));
    }
}

/// Whether this device is in use, for the peers allowed `awake`. Nothing is
/// read while there is none.
#[derive(Default)]
struct Watch {
    presence: Option<wsf_platform::Presence>,
    checked: Option<Instant>,
    locked: bool,
    /// When it last said that it is in use; `None` while it is not.
    announced: Option<Instant>,
}

impl Watch {
    async fn check(&mut self, node: &Node) {
        if self.checked.is_some_and(|at| at.elapsed() < PRESENCE_POLL) {
            return;
        }
        self.checked = Some(Instant::now());
        let wanted = node.peers().iter().any(|p| p.peer.allow_awake);
        if !wanted && self.presence.is_none() {
            return;
        }
        // Each step may wait for the desktop on Linux.
        let presence = self.presence.take();
        let read = tokio::task::spawn_blocking(move || {
            // Dropped here if nobody wants it any more.
            let presence = presence.filter(|_| wanted);
            let presence = presence.or_else(|| wanted.then(wsf_platform::Presence::new))?;
            Some((presence.locked(), presence.idle(), presence))
        });
        let Ok(Some((locked, idle, presence))) = read.await else {
            *self = Watch {
                checked: self.checked,
                ..Watch::default()
            };
            return;
        };
        self.presence = Some(presence);
        self.locked = locked;
        if !node.in_use(locked, idle) {
            self.announced = None;
        } else if self
            .announced
            .is_none_or(|at| at.elapsed() >= PRESENCE_REPEAT)
        {
            node.announce_use();
            self.announced = Some(Instant::now());
        }
    }
}

/// Keeps the screen saver and the display timeout away while a display stream
/// runs here, as viewer or source, while a device is controlled, or while a
/// peer that this device stays awake together with is in use. That last one
/// holds nothing at a lock screen: it would only burn the display. Tells those
/// peers when this device is in use.
// ponytail: polled once a second; node events if the delay matters.
async fn keep_awake(svc: Service) {
    let mut watch = Watch::default();
    let mut renewed = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut held = None;
    let mut warned = false;
    // Asked since busy last went false. Without a portal each attempt costs a
    // thread, a runtime and a D-Bus connection on Linux, so once is enough.
    let mut asked = false;
    loop {
        tick.tick().await;
        let node = &svc.node;
        watch.check(node).await;
        let together = node.kept_awake() && !watch.locked;
        let streaming = node
            .displays()
            .iter()
            .any(|d| d.state == DisplayState::Running);
        let busy = streaming || node.ownership() != Ownership::Local || together;
        if !busy {
            asked = false;
            // Taking and dropping it can wait for the desktop portal on Linux.
            if let Some(guard) = held.take() {
                let _ = tokio::task::spawn_blocking(move || drop(guard)).await;
            }
        } else if held.is_none() && !asked {
            asked = true;
            let take = || wsf_platform::keep_awake(KEEP_AWAKE_REASON);
            match tokio::task::spawn_blocking(take).await {
                Ok(Ok(guard)) => {
                    held = Some(guard);
                    renewed = Instant::now();
                }
                Ok(Err(e)) if !warned => {
                    svc.line(
                        LineKind::Other,
                        format!("cannot keep the display awake: {e}"),
                    );
                    warned = true;
                }
                _ => {}
            }
        }
        if let Some(guard) = &held
            && together
            && renewed.elapsed() >= PRESENCE_REPEAT
        {
            // Else two Macs could take it for a person's input, each because of
            // the other, and never lock.
            if guard.renew() {
                node.note_own_input();
            }
            renewed = Instant::now();
        }
    }
}

/// What the OS shows as the reason, for example in `powercfg /requests`.
const KEEP_AWAKE_REASON: &str =
    "Workstation Fabric is showing or streaming a display, or a device is controlled or in use";

/// Prints OS permissions the adapters lack (macOS and Linux) and returns the
/// whole report.
fn report_permissions() -> Vec<OsPermission> {
    let report = wsf_platform::permissions();
    let missing: Vec<_> = report.iter().filter(|p| !p.granted).collect();
    for p in &missing {
        println!(
            "permission missing: {}, needed for {}",
            p.name, p.needed_for
        );
    }
    if !missing.is_empty() {
        let help = if cfg!(target_os = "macos") {
            MACOS_PERMISSION_HELP
        } else {
            LINUX_PERMISSION_HELP
        };
        println!("{help}");
    }
    report
        .into_iter()
        .map(|p| OsPermission {
            name: p.name.to_string(),
            granted: p.granted,
            needed_for: p.needed_for.to_string(),
        })
        .collect()
}

const MACOS_PERMISSION_HELP: &str = "\
grant them in System Settings > Privacy & Security, to the app macOS names
(the terminal app when wsf runs in a terminal), then restart wsf:
- Input Monitoring: its own list on every version.
- Post Event: under Accessibility on macOS 26 and earlier, Device Control and
  Data Access on 27.0 to 27.2, System & App Protection Override on 27.3 and
  later. On 27.3 there may be no prompt: add the app with +, accept each
  warning, and expect a menu bar indicator while wsf runs.
- Screen & System Audio Recording (Screen Recording before macOS 15): its own
  list. Since macOS 15 it must be confirmed again about once a month. macOS 27
  may list the app under Remote Desktop instead; wsf cannot check that, so
  ignore this line if peers see the display.
- Paste from Other Apps (macOS 15.4 and later): set the app to Allow, or a
  shared clipboard may ask at every copy. Only matters with
  `allow <peer> clipboard`.";

const LINUX_PERMISSION_HELP: &str = "\
peers can control this device in a GNOME 45+ or KDE Plasma 6.1+ Wayland
session (xdg-desktop-portal with its GNOME or KDE backend; a dialog asks once
per login, or never again where the desktop keeps the grant) or in an X11
session (XTEST). On sway, Hyprland and other wlroots compositors, which lack
the RemoteDesktop portal, wsf uses their virtual pointer and keyboard
protocols: they ask nobody, so the control permission of a peer is the only
gate (with Hyprland's permission system on, allow wsf's virtual keyboard).
Peers can view its screens and extend its desktop in a Wayland session with the
ScreenCast portal and PipeWire (libpipewire-0.3). The desktop asks once per
screen or virtual display. An NVIDIA GPU encodes through NVENC
(libnvidia-encode and libcuda, part of NVIDIA's proprietary driver), an AMD or
Intel GPU through VA-API (libva, libva-drm and the Mesa or Intel driver). If
/dev/dri/renderD* cannot be opened for VA-API, add your user to the `render`
group and log in again.";

/// Starts local input capture, or explains why it is unavailable.
fn start_capture(home: &Path, node: &Arc<Node>) -> Option<wsf_platform::Capture> {
    let asked = node.clone();
    let crossings = move || asked.crossings();
    match wsf_platform::Capture::start(home, node.suppression(), crossings) {
        Ok((capture, events)) => {
            node.set_starts_at_edges(capture.starts_at_edges());
            node.attach_capture(events, |x, y| {
                if let Err(e) = wsf_platform::warp_cursor(x, y) {
                    tracing::debug!("cannot move the cursor: {e}");
                }
            });
            let hotkey = if cfg!(target_os = "macos") {
                "Control+Option+Shift+F12 (with Fn on laptop keyboards)"
            } else {
                "Ctrl+Alt+Shift+F12"
            };
            println!("input capture on; emergency release: {hotkey}");
            Some(capture)
        }
        Err(e) => {
            println!("input capture unavailable, continuing without it: {e}");
            None
        }
    }
}

fn bind_addr(bind: Option<&str>, port: u16) -> Result<SocketAddr> {
    let Some(bind) = bind else {
        let mut addr = NodeConfig::new(PathBuf::new()).bind;
        addr.set_port(port);
        return Ok(addr);
    };
    if let Ok(addr) = bind.parse::<SocketAddr>() {
        return Ok(addr);
    }
    let ip: IpAddr = bind
        .parse()
        .with_context(|| format!("invalid --bind address {bind:?}"))?;
    Ok(SocketAddr::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_addr_honours_port_and_bind() {
        assert_eq!(bind_addr(None, 47811).unwrap().port(), 47811);
        assert_eq!(
            bind_addr(Some("127.0.0.1"), 5000).unwrap(),
            "127.0.0.1:5000".parse().unwrap()
        );
        assert_eq!(
            bind_addr(Some("127.0.0.1:6000"), 5000).unwrap(),
            "127.0.0.1:6000".parse().unwrap()
        );
        assert!(bind_addr(Some("nonsense"), 5000).is_err());
    }

    #[test]
    fn a_word_with_spaces_from_the_terminal_stays_one() {
        let line =
            |words: &[&str]| console_line(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        let sent = line(&["file", "send", "k7f2", r"D:\My Docs\a.pdf"]);
        assert_eq!(commands::words(&sent)[3], r"D:\My Docs\a.pdf");
        // A whole line in quotes is read as in the console.
        assert_eq!(line(&["context save My Work"]), "context save My Work");
        assert_eq!(line(&["status"]), "status");
    }

    #[test]
    fn service_flags_only_narrow_the_file() {
        let args = |flags: &[&str]| {
            let cli = Cli::parse_from([&["wsf", "service"], flags].concat());
            let Command::Service(args) = cli.command else {
                unreachable!()
            };
            args
        };
        let all_on = ServiceSettings {
            kvm: true,
            inject: true,
            discovery: true,
            notices: true,
            shared_control: false,
            clipboard_viewing: false,
        };
        let all_off = ServiceSettings {
            kvm: false,
            inject: false,
            discovery: false,
            notices: true,
            shared_control: false,
            clipboard_viewing: false,
        };
        let none = args(&[]);
        let all = args(&["--kvm", "--no-inject", "--no-discovery"]);
        assert_eq!(effective(Some(all_on), &none), all_on);
        assert_eq!(effective(Some(all_off), &none), all_off);
        let narrowed = effective(Some(all_on), &all);
        assert_eq!((narrowed.inject, narrowed.discovery), (false, false));
        assert!(effective(Some(all_off), &all).kvm);
        // `wsf run` ignores the file and hooks nothing without --kvm.
        let run = effective(None, &none);
        assert_eq!((run.kvm, run.inject, run.discovery), (false, true, true));
    }
}
