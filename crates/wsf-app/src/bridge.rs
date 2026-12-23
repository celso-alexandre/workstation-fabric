//! The app's client of the background service. A tokio runtime on a thread of
//! its own holds the control connection; GPUI and this thread talk through
//! `async-channel`. If no service answers, it starts `wsf service` from the
//! app's own directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, timeout};
use wsf_core::control::{
    Client, Event, EventLine, PairingPrompt, Picture, Reply, Request, Snapshot,
};
use wsf_platform::ipc::{self, ClientStream};
use wsf_platform::{start_service, wsf_command};

use crate::i18n;
use crate::tr;

/// How long a starting or restarting service may take to answer.
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a service this app started may take while it runs: an OS key
/// store may wait 60 s on a prompt, and a start can make several calls.
const PROMPT_TIMEOUT: Duration = Duration::from_secs(180);
const RETRY: Duration = Duration::from_millis(100);
/// How often it looks for a service after the one it was connected to went away.
const LOOK: Duration = Duration::from_secs(1);
/// How often snapshots are fetched while the window shows display counters.
const POLL: Duration = Duration::from_secs(1);
/// The exit code of `wsf service` when the identity key is lost or cannot be
/// read.
const EXIT_KEY: i32 = 3;

/// From GPUI to the service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToService {
    /// One console command line.
    Run(String),
    Answer {
        prompt: u64,
        accept: bool,
    },
    /// Connect again, starting the service if none runs.
    Reconnect,
    /// Fetch the thumbnail of a copy; answered by [`FromService::Thumbnail`].
    Thumbnail(u32),
    /// Stop the service and start it again.
    Restart,
    /// Stop the service; then the app quits.
    Quit,
    /// Stop the service for an update and do not start it again; answered by
    /// [`FromService::StoppedForUpdate`]. A [`ToService::Reconnect`] starts it again.
    StopForUpdate,
    /// Fetch a snapshot every second (`true`), or only after `changed`. The
    /// counters of running displays change without a `changed` event.
    Poll(bool),
    /// While the service is stopped: delete this device's identity and every
    /// pairing (`wsf identity reset --yes`), then start the service, which
    /// makes a new identity.
    NewIdentity,
}

/// The state of the connection, for the window and the tray.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceState {
    Connecting,
    Connected,
    /// Not reachable, with the reason.
    Stopped(String),
    /// The service speaks another control protocol version; the text names
    /// both.
    Mismatch(String),
    /// The service stopped at its start because the identity key is lost or
    /// cannot be read (exit code 3); the last line of service.log.
    KeyProblem(String),
}

/// From the service to GPUI.
#[derive(Debug, Clone, PartialEq)]
pub enum FromService {
    State(ServiceState),
    Snapshot(Box<Snapshot>),
    Line(EventLine),
    Prompt(Option<PairingPrompt>),
    Raise,
    /// The answer to a [`ToService::Run`]: the printed text or the error.
    Reply {
        line: String,
        result: Result<String, String>,
    },
    /// The thumbnail of a copy as PNG, if there still is one.
    Thumbnail {
        id: u32,
        png: Option<Picture>,
    },
    /// The service was asked to stop: quit now.
    Quit,
    /// The answer to [`ToService::StopForUpdate`]: the service stopped and released the home,
    /// or why not.
    StoppedForUpdate(Result<(), String>),
}

/// GPUI's end of the bridge. Sends never block; with no bridge thread behind
/// it (see [`Bridge::detached`]) they go nowhere.
#[derive(Clone)]
pub struct Bridge {
    tx: async_channel::Sender<ToService>,
}

impl Bridge {
    /// Starts the bridge thread for the service of `home`.
    pub fn start(home: PathBuf) -> io::Result<(Bridge, async_channel::Receiver<FromService>)> {
        let (tx, commands) = async_channel::unbounded();
        let (events, rx) = async_channel::unbounded();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        // Weak: the bridge ends when GPUI drops its sender.
        let again = tx.downgrade();
        std::thread::Builder::new()
            .name("wsf-bridge".into())
            .spawn(move || runtime.block_on(run(home, commands, again, events)))?;
        Ok((Bridge { tx }, rx))
    }

    /// A bridge to nothing, for views drawn without a service.
    pub fn detached() -> Bridge {
        Bridge {
            tx: async_channel::unbounded().0,
        }
    }

    /// A bridge whose messages a test reads.
    #[cfg(test)]
    pub(crate) fn recorded() -> (Bridge, async_channel::Receiver<ToService>) {
        let (tx, rx) = async_channel::unbounded();
        (Bridge { tx }, rx)
    }

    pub fn send(&self, msg: ToService) {
        let _ = self.tx.try_send(msg);
    }

    pub fn run(&self, command: &crate::model::Command) {
        self.send(ToService::Run(command.line()));
    }
}

enum ConnectError {
    Mismatch(String),
    Other(String),
    /// The last line of service.log of a service that exited with code 3.
    KeyProblem(String),
    /// A command that ends the wait: Quit or StopForUpdate.
    Interrupted(ToService),
}

/// How a connection ended.
enum Ended {
    Lost(String),
    Restart,
    /// Stopped for an update.
    Update,
    Quit,
    /// GPUI is gone.
    Gone,
}

async fn run(
    home: PathBuf,
    commands: async_channel::Receiver<ToService>,
    again: async_channel::WeakSender<ToService>,
    events: async_channel::Sender<FromService>,
) {
    let send = |msg| {
        let _ = events.try_send(msg);
    };
    let mut child: Option<Child> = None;
    let mut mismatch: Option<String> = None;
    let mut connect = true;
    let mut poll = false;
    // A command that ended a wait for the service, handled below.
    let mut next: Option<ToService> = None;
    // The service went away unasked: `wsf restart`, or it crashed.
    let mut lost = false;
    loop {
        if connect {
            lost = false;
            send(FromService::State(ServiceState::Connecting));
            let mut deferred = Vec::new();
            let result = connect_or_start(&home, &mut child, &commands, &mut deferred).await;
            // Commands that came during the wait, in their order, for
            // whatever serves them now.
            if let Some(tx) = again.upgrade() {
                for command in deferred {
                    let _ = tx.try_send(command);
                }
            }
            match result {
                Ok(client) => {
                    mismatch = None;
                    match serve(client, &home, &commands, &events, &mut poll).await {
                        Ended::Quit => {
                            send(FromService::Quit);
                            return;
                        }
                        Ended::Gone => return,
                        Ended::Restart => continue,
                        Ended::Update => {
                            send(FromService::StoppedForUpdate(stopped(&home).await));
                            send(FromService::State(ServiceState::Stopped(
                                tr!("stopped for an update").into(),
                            )));
                        }
                        Ended::Lost(reason) => {
                            lost = true;
                            send(FromService::State(ServiceState::Stopped(reason)))
                        }
                    }
                }
                Err(ConnectError::Mismatch(text)) => {
                    mismatch = Some(text.clone());
                    send(FromService::State(ServiceState::Mismatch(text)));
                }
                Err(ConnectError::KeyProblem(line)) => {
                    send(FromService::State(ServiceState::KeyProblem(line)));
                }
                Err(ConnectError::Other(reason)) => {
                    send(FromService::State(ServiceState::Stopped(reason)));
                }
                Err(ConnectError::Interrupted(command)) => {
                    // The service this app was starting stops with it.
                    if let Some(mut starting) = child.take() {
                        let _ = starting.kill();
                        let _ = starting.wait();
                    }
                    send(FromService::State(ServiceState::Stopped(
                        tr!("the background service did not start").into(),
                    )));
                    next = Some(command);
                }
            }
        }
        connect = false;
        let command = match next.take() {
            Some(command) => command,
            None => tokio::select! {
                command = commands.recv() => match command {
                    Ok(command) => command,
                    Err(_) => return,
                },
                () = service_runs(&home), if lost => ToService::Reconnect,
            },
        };
        match command {
            ToService::Quit => {
                send(FromService::Quit);
                return;
            }
            ToService::Reconnect => connect = true,
            ToService::Restart => {
                if let Some(text) = mismatch.take()
                    && let Err(e) = stop_other_version(&home, &text).await
                {
                    send(FromService::State(ServiceState::Stopped(tr!(
                        "cannot stop the running service: {why}",
                        why = e
                    ))));
                    continue;
                }
                wait_unlocked(&home).await;
                connect = true;
            }
            ToService::StopForUpdate => {
                // Not connected: a service of another version may still hold the home.
                if let Some(text) = mismatch.take() {
                    let _ = stop_other_version(&home, &text).await;
                }
                send(FromService::StoppedForUpdate(stopped(&home).await));
            }
            ToService::Run(line) => send(FromService::Reply {
                line,
                result: Err(tr!("the background service is not running").into()),
            }),
            ToService::Answer { .. } | ToService::Thumbnail(_) => {}
            ToService::Poll(on) => poll = on,
            ToService::NewIdentity => match new_identity(&home).await {
                Ok(()) => connect = true,
                Err(e) => send(FromService::State(ServiceState::Stopped(tr!(
                    "cannot make a new identity: {why}",
                    why = i18n::service(&e)
                )))),
            },
        }
    }
}

/// Serves one connection until it ends. While `poll` is set it also fetches
/// a snapshot every [`POLL`].
async fn serve(
    mut client: Client<ClientStream>,
    home: &Path,
    commands: &async_channel::Receiver<ToService>,
    events: &async_channel::Sender<FromService>,
    poll: &mut bool,
) -> Ended {
    let send = |msg| {
        let _ = events.try_send(msg);
    };
    let lost = |e: wsf_core::Error| Ended::Lost(i18n::service(&e.to_string()));
    if let Err(e) = client.request(Request::Subscribe).await {
        return lost(e);
    }
    match client.snapshot().await {
        Ok(snapshot) => send(FromService::Snapshot(Box::new(snapshot))),
        Err(e) => return lost(e),
    }
    send(FromService::State(ServiceState::Connected));
    let mut ticker = interval(POLL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = ticker.tick(), if *poll => match client.snapshot().await {
                Ok(snapshot) => send(FromService::Snapshot(Box::new(snapshot))),
                Err(e) => return lost(e),
            },
            event = client.next_event() => match event {
                Ok(Event::Changed) => match client.snapshot().await {
                    Ok(snapshot) => send(FromService::Snapshot(Box::new(snapshot))),
                    Err(e) => return lost(e),
                },
                Ok(Event::Line(line)) => send(FromService::Line(line)),
                Ok(Event::Pairing { prompt }) => send(FromService::Prompt(prompt)),
                Ok(Event::Raise) => send(FromService::Raise),
                Err(e) => return lost(e),
            },
            command = commands.recv() => match command {
                Err(_) => return Ended::Gone,
                Ok(ToService::Run(line)) => match client.run(&line).await {
                    Ok(text) => send(FromService::Reply { line, result: Ok(text) }),
                    Err(wsf_core::Error::Service(e)) => {
                        send(FromService::Reply { line, result: Err(e) });
                    }
                    Err(e) => return lost(e),
                },
                Ok(ToService::Answer { prompt, accept }) => {
                    match client.request(Request::PairAnswer { prompt, accept }).await {
                        Ok(_) => {}
                        Err(wsf_core::Error::Service(e)) => send(FromService::Reply {
                            line: "pairing answer".into(),
                            result: Err(e),
                        }),
                        Err(e) => return lost(e),
                    }
                }
                Ok(ToService::Thumbnail(id)) => {
                    let png = match client.request(Request::ClipThumbnail { id }).await {
                        Ok(Reply::Image(png)) => Some(png),
                        // The copy is gone by now.
                        Ok(_) | Err(wsf_core::Error::Service(_)) => None,
                        Err(e) => return lost(e),
                    };
                    send(FromService::Thumbnail { id, png });
                }
                Ok(ToService::Reconnect | ToService::NewIdentity) => {}
                Ok(ToService::Poll(on)) => {
                    if on && !*poll {
                        ticker.reset();
                    }
                    *poll = on;
                }
                Ok(ToService::Quit) => {
                    let _ = client.shutdown().await;
                    return Ended::Quit;
                }
                Ok(command @ (ToService::Restart | ToService::StopForUpdate)) => {
                    let _ = client.shutdown().await;
                    // The connection closes when the service stops serving.
                    let _ = timeout(START_TIMEOUT, async {
                        while client.next_event().await.is_ok() {}
                    })
                    .await;
                    drop(client);
                    if command == ToService::StopForUpdate {
                        return Ended::Update;
                    }
                    wait_unlocked(home).await;
                    return Ended::Restart;
                }
            },
        }
    }
}

/// Connects to the service of `home`, starting it if none listens. While it
/// waits, Quit and StopForUpdate end the wait; other commands go to
/// `deferred`, in order.
async fn connect_or_start(
    home: &Path,
    child: &mut Option<Child>,
    commands: &async_channel::Receiver<ToService>,
    deferred: &mut Vec<ToService>,
) -> Result<Client<ClientStream>, ConnectError> {
    let begun = Instant::now();
    let log = home.join("service.log");
    // A service started by this call, not by an earlier one.
    let mut started = false;
    loop {
        match ipc::connect(home).await {
            Ok(stream) => {
                return Client::connect(stream).await.map_err(|e| match e {
                    wsf_core::Error::Service(text) => ConnectError::Mismatch(text),
                    e => ConnectError::Other(i18n::service(&e.to_string())),
                });
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                // A held lock means a service is starting or stopping: wait.
                // So does a service this app started that still runs: it
                // takes the lock only after its adapters are open, and on
                // Wayland that waits for the portal's permission dialog.
                // A service this app started that stopped, in this call or
                // after an earlier one gave up on it: exit code 3 says why,
                // read before a new start truncates its log.
                let exited = child.as_mut().and_then(|c| c.try_wait().ok().flatten());
                if let Some(status) = exited {
                    *child = None;
                    if let Some(error) = stopped_service(status, started, &log) {
                        return Err(error);
                    }
                }
                if child.is_none() && !started && !home_locked(home) {
                    let started_now = wsf().and_then(|wsf| start_service(&wsf, home, &[]));
                    *child = Some(started_now.map_err(|e| {
                        ConnectError::Other(tr!(
                            "cannot start the background service: {error}",
                            error = e
                        ))
                    })?);
                    started = true;
                }
                // Ours, or one an earlier call started and still waits for.
                let limit = wait_limit(child.is_some());
                if begun.elapsed() >= limit {
                    return Err(ConnectError::Other(tr!(
                        "the background service did not answer within {n} s; it may be waiting \
                         for a permission dialog. See {path}",
                        n = limit.as_secs(),
                        path = log.display()
                    )));
                }
                tokio::select! {
                    () = sleep(RETRY) => {}
                    command = commands.recv() => match command {
                        Ok(command @ (ToService::Quit | ToService::StopForUpdate)) => {
                            return Err(ConnectError::Interrupted(command));
                        }
                        Ok(command) => deferred.push(command),
                        // GPUI is gone: quitting is all that is left.
                        Err(_) => return Err(ConnectError::Interrupted(ToService::Quit)),
                    },
                }
            }
            Err(e) => return Err(ConnectError::Other(e.to_string())),
        }
    }
}

/// Why a service this app started stopped at its start: with exit code 3
/// the last line of its log (the identity key), else the status.
fn exit_error(status: ExitStatus, log: &Path) -> ConnectError {
    if status.code() == Some(EXIT_KEY) {
        let text = fs::read_to_string(log).unwrap_or_default();
        let line = crate::model::last_line(&text).unwrap_or_default();
        return ConnectError::KeyProblem(line.to_string());
    }
    ConnectError::Other(tr!(
        "the background service stopped at its start ({status}); see {path}",
        status,
        path = log.display()
    ))
}

/// What a service this app started tells by stopping before it answered:
/// exit code 3 is the key card whoever started it; any other exit is an
/// error only for one this call started. An earlier one (a Restart's old
/// service still shutting down, say) is just replaced.
fn stopped_service(status: ExitStatus, ours: bool, log: &Path) -> Option<ConnectError> {
    (status.code() == Some(EXIT_KEY) || ours).then(|| exit_error(status, log))
}

/// How long to wait for the service to answer: longer while one this app
/// started still runs, since an OS key store may wait for a prompt.
fn wait_limit(own_service_runs: bool) -> Duration {
    if own_service_runs {
        PROMPT_TIMEOUT
    } else {
        START_TIMEOUT
    }
}

/// Waits until a service answers on `home`, whoever starts it.
async fn service_runs(home: &Path) {
    loop {
        sleep(LOOK).await;
        if ipc::connect(home).await.is_ok() {
            return;
        }
    }
}

/// Whether a node holds the home's lock.
fn home_locked(home: &Path) -> bool {
    matches!(
        wsf_core::lock_home(home),
        Err(wsf_core::Error::AlreadyRunning(_))
    )
}

/// Waits until no node holds the home's lock, for at most [`START_TIMEOUT`].
async fn wait_unlocked(home: &Path) {
    let deadline = Instant::now() + START_TIMEOUT;
    while home_locked(home) && Instant::now() < deadline {
        sleep(RETRY).await;
    }
}

/// Waits for the service of `home` to release the home: `Ok` once it did,
/// the reason if it still holds it after [`START_TIMEOUT`].
async fn stopped(home: &Path) -> Result<(), String> {
    wait_unlocked(home).await;
    if home_locked(home) {
        Err(tr!(
            "the background service did not stop within 10 s; is `wsf run` running in a terminal?"
        )
        .into())
    } else {
        Ok(())
    }
}

/// `wsf` in the app's directory.
fn wsf() -> io::Result<PathBuf> {
    let name = format!("wsf{}", std::env::consts::EXE_SUFFIX);
    Ok(std::env::current_exe()?.with_file_name(name))
}

/// Runs `wsf identity reset --yes` from the app's directory: deletes this
/// device's identity and every pairing. Fails while a node holds the home.
async fn new_identity(home: &Path) -> Result<(), String> {
    let exe = wsf().map_err(|e| e.to_string())?;
    let mut command = wsf_command(&exe, home);
    command.args(["identity", "reset", "--yes"]);
    let out = tokio::task::spawn_blocking(move || command.output())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{}: {e}", exe.display()))?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    Err(crate::model::last_line(&err).map_or_else(|| out.status.to_string(), str::to_string))
}

/// Stops a service that speaks another protocol version: says hello in its
/// version, taken from its refusal, then asks it to shut down.
async fn stop_other_version(home: &Path, refusal: &str) -> io::Result<()> {
    let version: u32 = refusal
        .split("version ")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|digits| digits.parse().ok())
        .ok_or_else(|| io::Error::other(tr!("its protocol version is unknown")))?;
    let mut stream = ipc::connect(home).await?;
    let lines = format!(
        "{{\"id\":1,\"req\":{{\"hello\":{{\"version\":{version}}}}}}}\n{{\"id\":2,\"req\":\"shutdown\"}}\n"
    );
    stream.write_all(lines.as_bytes()).await?;
    let mut rest = Vec::new();
    let _ = timeout(START_TIMEOUT, stream.read_to_end(&mut rest)).await;
    Ok(())
}

/// Asks the app that holds the home to show its window (the single instance
/// check), through the service.
pub fn raise_running(home: &Path) -> wsf_core::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let raise = async {
            let mut client = Client::connect(ipc::connect(home).await?).await?;
            client.request(Request::Raise).await.map(drop)
        };
        timeout(Duration::from_secs(5), raise)
            .await
            .map_err(|_| wsf_core::Error::Timeout)?
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use wsf_core::control::{Handler, Ran, Server};

    use super::*;

    fn exited_with(code: u32) -> ExitStatus {
        #[cfg(windows)]
        {
            use std::os::windows::process::ExitStatusExt;
            ExitStatus::from_raw(code)
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            ExitStatus::from_raw((code as i32) << 8)
        }
    }

    #[test]
    fn exit_code_3_shows_the_last_line_of_the_service_log() {
        let dir = std::env::temp_dir().join(format!("wsf-bridge-exit-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let log = dir.join("service.log");
        let line = "cannot read the identity key from the Secret Service: it stayed locked";
        fs::write(&log, format!("WARN earlier\n{line}\n")).unwrap();
        assert!(matches!(
            exit_error(exited_with(3), &log),
            ConnectError::KeyProblem(text) if text == line
        ));
        assert!(matches!(
            exit_error(exited_with(1), &log),
            ConnectError::Other(text) if text.contains("stopped at its start")
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_running_service_of_this_app_gets_time_for_key_store_prompts() {
        // Three key store calls of 60 s each.
        assert_eq!(wait_limit(true), Duration::from_secs(180));
        assert_eq!(wait_limit(false), Duration::from_secs(10));
    }

    #[test]
    fn an_earlier_service_that_stopped_cleanly_is_replaced() {
        let log = Path::new("no-such-folder").join("service.log");
        // A Restart's old service, still shutting down when the wait began.
        assert!(stopped_service(exited_with(0), false, &log).is_none());
        assert!(matches!(
            stopped_service(exited_with(0), true, &log),
            Some(ConnectError::Other(_))
        ));
        assert!(matches!(
            stopped_service(exited_with(3), false, &log),
            Some(ConnectError::KeyProblem(_))
        ));
    }

    struct Fake(tokio::sync::broadcast::Sender<Event>);

    impl Handler for Fake {
        fn snapshot(&self) -> Snapshot {
            crate::model::tests::snapshot(Vec::new())
        }
        async fn run(&self, _: String) -> Result<Ran, String> {
            Err("not used here".into())
        }
        fn pair_answer(&self, _: u64, _: bool) -> Result<(), String> {
            Err("not used here".into())
        }
        fn clip_thumbnail(&self, _: u32) -> Option<Vec<u8>> {
            None
        }
        fn events(&self) -> &tokio::sync::broadcast::Sender<Event> {
            &self.0
        }
        fn shutdown(&self) {}
    }

    /// A service of `home` until its runtime is dropped.
    fn fake_service(home: &Path) -> tokio::runtime::Runtime {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut listener = runtime.block_on(async { ipc::listen(home).unwrap() });
        let server = Server::new(Arc::new(Fake(tokio::sync::broadcast::channel(4).0)));
        runtime.spawn(async move {
            while let Ok(stream) = listener.accept().await {
                server.accept(stream);
            }
        });
        runtime
    }

    /// `wsf restart` takes the service away and brings another: the app finds
    /// it unasked.
    #[test]
    fn the_app_connects_again_when_the_service_comes_back() {
        let home = std::env::temp_dir().join(format!("wsf-bridge-back-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();
        let service = fake_service(&home);
        let (bridge, events) = Bridge::start(home.clone()).unwrap();
        let until = |what: &str, wanted: fn(&ServiceState) -> bool| {
            let deadline = Instant::now() + START_TIMEOUT;
            loop {
                match events.try_recv() {
                    Ok(FromService::State(state)) if wanted(&state) => break,
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
                assert!(Instant::now() < deadline, "not {what} in time");
            }
        };
        until("connected", |s| *s == ServiceState::Connected);
        service.shutdown_background();
        until("stopped", |s| matches!(s, ServiceState::Stopped(_)));
        let service = fake_service(&home);
        until("connected again", |s| *s == ServiceState::Connected);
        drop((bridge, service));
        let _ = fs::remove_dir_all(home);
    }

    /// A node holds the home and no service answers: the wait would last
    /// 10 s. Quit and StopForUpdate end it at once; other commands wait.
    #[tokio::test]
    async fn quit_and_stop_for_update_end_the_wait_for_the_service() {
        let home = std::env::temp_dir().join(format!("wsf-bridge-wait-{}", std::process::id()));
        let lock = wsf_core::lock_home(&home).unwrap();
        for last in [ToService::Quit, ToService::StopForUpdate] {
            let (tx, commands) = async_channel::unbounded();
            tx.try_send(ToService::Run("status".into())).unwrap();
            tx.try_send(ToService::Restart).unwrap();
            tx.try_send(last.clone()).unwrap();
            let (mut child, mut deferred) = (None, Vec::new());
            let begun = Instant::now();
            let result = connect_or_start(&home, &mut child, &commands, &mut deferred).await;
            assert!(matches!(result, Err(ConnectError::Interrupted(ref c)) if *c == last));
            assert_eq!(
                deferred,
                [ToService::Run("status".into()), ToService::Restart]
            );
            assert!(begun.elapsed() < START_TIMEOUT);
        }
        drop(lock);
        fs::remove_dir_all(home).unwrap();
    }
}
