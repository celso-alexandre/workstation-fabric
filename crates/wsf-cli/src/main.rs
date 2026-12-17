//! `wsf`: command-line front end and interactive test console.

use std::env;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{ArgAction, Parser, Subcommand};
use tokio::sync::{broadcast, mpsc};
use wsf_core::{
    DEFAULT_PORT, DeviceId, DiscoveredPeer, Identity, Node, NodeConfig, NodeEvent, PendingPairing,
    TrustStore, discovery, lock_home,
};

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
    /// Print this device's ID, name and home. Creates the identity if missing.
    Id,
    /// Browse the local network for other nodes.
    Discover {
        #[arg(long, default_value_t = 3)]
        secs: u64,
    },
    /// List paired devices.
    Peers,
    /// Remove a paired device while no node is running.
    Unpair {
        /// Device ID or a unique prefix of at least 6 characters.
        id: String,
    },
    /// Start the node and an interactive console on standard input.
    Run {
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
    },
}

fn main() -> ExitCode {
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
    let result = tokio::runtime::Runtime::new()
        .context("cannot start the async runtime")
        .and_then(|rt| rt.block_on(run(cli)));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    let home = home_dir(cli.home)?;
    match cli.command {
        Command::Id => {
            let identity = Identity::load_or_create(&home)?;
            let name = wsf_core::device_name(&home, None)?;
            println!("id    {}", identity.id());
            println!("short {}", identity.id().short());
            println!("name  {name}");
            println!("home  {}", home.display());
        }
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
                    anyhow::anyhow!("{e}; use `unpair` in its console instead")
                }
                e => e.into(),
            })?;
            let mut trust = TrustStore::load(&home)?;
            let id = trust.resolve_prefix(&id)?;
            trust.remove(id)?;
            println!("unpaired {}", id.short());
        }
        Command::Run {
            port,
            bind,
            name,
            no_discovery,
            peer_addrs,
        } => {
            let cfg = NodeConfig {
                bind: bind_addr(bind.as_deref(), port)?,
                device_name: name,
                discovery: !no_discovery,
                manual_addrs: peer_addrs,
                ..NodeConfig::new(home)
            };
            console(Arc::new(Node::start(cfg).await?)).await;
        }
    }
    Ok(())
}

fn home_dir(arg: Option<PathBuf>) -> Result<PathBuf> {
    let non_empty = |key| {
        env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(home) = arg.or_else(|| non_empty("WSF_HOME")) {
        return Ok(home);
    }
    let base = if cfg!(windows) {
        non_empty("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        non_empty("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        non_empty("XDG_DATA_HOME").or_else(|| non_empty("HOME").map(|h| h.join(".local/share")))
    };
    base.map(|b| b.join("workstation-fabric"))
        .context("cannot find a data directory; pass --home or set WSF_HOME")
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

fn list<T: ToString>(items: &[T]) -> String {
    if items.is_empty() {
        return "-".into();
    }
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

fn describe_discovered(d: &DiscoveredPeer) -> String {
    let mut line = format!("{} {} {}", d.id.short(), d.name, list(&d.addrs));
    if d.paired {
        line.push_str(" paired");
    }
    if d.pairing_open {
        line.push_str(" pairing-open");
    }
    line
}

const HELP: &str = "commands:
  status                    this device
  peers                     paired devices and sessions
  discovered                devices seen on the network
  pair <id-prefix|host:port>  pair with a device that has its window open
  accept [secs]             open the pairing window (default 120 s)
  unpair <id-prefix>        remove a paired device
  ping <id-prefix> [count]  measure round-trip time
  quit                      shut down";

/// Messages from background tasks to the console loop.
enum Msg {
    Line(String),
    Prompt(PendingPairing),
}

async fn console(node: Arc<Node>) {
    println!("listening {}", node.local_addr());
    println!("id {} {}", node.id(), node.name());
    println!("type `help` for commands");
    let mut events = node.subscribe();
    let (tx, mut rx) = mpsc::channel::<Msg>(16);

    // A plain thread, so a blocked stdin read never delays shutdown.
    // End of input leaves the node running until Ctrl+C.
    let stdin_tx = tx.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if stdin_tx.blocking_send(Msg::Line(line)).is_err() {
                break;
            }
        }
    });

    let mut pending: Option<PendingPairing> = None;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            Some(msg) = rx.recv() => match msg {
                Msg::Line(line) => {
                    if let Some(p) = pending.take() {
                        let accept = matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes");
                        tokio::spawn(async move {
                            match p.decide(accept).await {
                                Ok(peer) => println!("pairing succeeded with {} {}", peer.id.short(), peer.name),
                                Err(e) => println!("pairing failed: {e}"),
                            }
                        });
                    } else if !command(&node, line.trim(), &tx).await {
                        break;
                    }
                }
                Msg::Prompt(p) => {
                    println!(
                        "code {} for {} {} ({}): does it match the other device? [y/N]",
                        p.code(),
                        p.peer_id().short(),
                        p.peer_name(),
                        p.peer_platform()
                    );
                    // A newer request replaces an unanswered one, which is rejected.
                    pending = Some(p);
                }
            },
            event = events.recv() => match event {
                Ok(event) => print_event(&event),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
    println!("shutting down");
    drop(pending);
    node.shutdown().await;
    println!("stopped");
}

fn print_event(event: &NodeEvent) {
    match event {
        NodeEvent::Discovered(d) => println!("discovered {}", describe_discovered(d)),
        NodeEvent::DiscoveryLost { id } => println!("lost {}", id.short()),
        NodeEvent::Connected { id, name, addr } => {
            println!("connected {} {name} {addr}", id.short())
        }
        NodeEvent::Disconnected { id, reason } => println!("disconnected {} {reason}", id.short()),
        NodeEvent::Paired { id, name } => println!("paired {} {name}", id.short()),
        NodeEvent::Unpaired { id, by_peer } => {
            let by = if *by_peer { " by peer" } else { "" };
            println!("unpaired {}{by}", id.short());
        }
        NodeEvent::PairingWindow { open } => {
            println!("pairing window {}", if *open { "open" } else { "closed" });
        }
    }
}

/// Runs one console command. Returns `false` to quit.
async fn command(node: &Arc<Node>, line: &str, tx: &mpsc::Sender<Msg>) -> bool {
    let mut words = line.split_whitespace();
    let Some(cmd) = words.next() else { return true };
    let args: Vec<&str> = words.collect();
    let result: Result<()> = match (cmd, args.as_slice()) {
        ("help", _) => {
            println!("{HELP}");
            Ok(())
        }
        ("quit" | "exit", _) => return false,
        ("status", _) => {
            println!("id {} {}", node.id(), node.name());
            println!("listening {}", node.local_addr());
            println!("platform {}", node.platform());
            Ok(())
        }
        ("peers", _) => {
            let peers = node.peers();
            if peers.is_empty() {
                println!("no paired devices");
            }
            for p in peers {
                match p.session {
                    Some(s) => println!(
                        "{} {} connected {} rtt {:.1} ms {} dialed by {}",
                        p.peer.id.short(),
                        p.peer.name,
                        s.addr,
                        s.rtt.as_secs_f64() * 1000.0,
                        s.platform,
                        if s.dialed_by_self { "us" } else { "peer" }
                    ),
                    None => println!(
                        "{} {} offline last {}",
                        p.peer.id.short(),
                        p.peer.name,
                        list(&p.peer.addrs)
                    ),
                }
            }
            Ok(())
        }
        ("discovered", _) => {
            let found = node.discovered();
            if found.is_empty() {
                println!("no devices discovered");
            }
            for d in found {
                println!("{}", describe_discovered(&d));
            }
            Ok(())
        }
        ("pair", [target]) => match pair_addr(node, target).await {
            Ok((addr, expected)) => {
                println!("pairing with {addr}");
                let (node, tx) = (node.clone(), tx.clone());
                tokio::spawn(async move {
                    match node.pair_with(addr).await {
                        // Dropping the pending pairing rejects it.
                        Ok(p) if expected.is_some_and(|id| id != p.peer_id()) => println!(
                            "pairing failed: {addr} is {}, not the requested device",
                            p.peer_id().short()
                        ),
                        Ok(p) => {
                            let _ = tx.send(Msg::Prompt(p)).await;
                        }
                        Err(e) => println!("pairing failed: {e}"),
                    }
                });
                Ok(())
            }
            Err(e) => Err(e),
        },
        ("accept", [] | [_]) => match args.first().map_or(Ok(120), |s| s.parse::<u64>()) {
            Ok(secs) => {
                let (node, tx) = (node.clone(), tx.clone());
                tokio::spawn(async move {
                    match node.accept_pairing(Duration::from_secs(secs)).await {
                        Ok(p) => {
                            let _ = tx.send(Msg::Prompt(p)).await;
                        }
                        Err(e) => println!("pairing failed: {e}"),
                    }
                });
                Ok(())
            }
            Err(_) => Err(anyhow::anyhow!("usage: accept [secs]")),
        },
        ("unpair", [prefix]) => match node.resolve(prefix) {
            Ok(id) => {
                let node = node.clone();
                tokio::spawn(async move {
                    if let Err(e) = node.unpair(id).await {
                        println!("error: {e}");
                    }
                });
                Ok(())
            }
            Err(e) => Err(e.into()),
        },
        ("ping", [prefix] | [prefix, _]) => {
            let count = args.get(1).map_or(Ok(4), |s| s.parse::<u32>());
            match (node.resolve(prefix), count) {
                (Ok(id), Ok(count)) => {
                    let node = node.clone();
                    tokio::spawn(async move { ping(&node, id, count).await });
                    Ok(())
                }
                (Err(e), _) => Err(e.into()),
                (_, Err(_)) => Err(anyhow::anyhow!("usage: ping <id-prefix> [count]")),
            }
        }
        _ => Err(anyhow::anyhow!("unknown command or arguments; type `help`")),
    };
    if let Err(e) = result {
        println!("error: {e:#}");
    }
    true
}

async fn ping(node: &Node, id: DeviceId, count: u32) {
    match node.ping(id, count).await {
        Ok(rtts) if !rtts.is_empty() => {
            let ms: Vec<f64> = rtts.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
            for (i, v) in ms.iter().enumerate() {
                println!("pong {} seq {} {v:.2} ms", id.short(), i + 1);
            }
            let min = ms.iter().copied().fold(f64::INFINITY, f64::min);
            let max = ms.iter().copied().fold(0.0, f64::max);
            let avg = ms.iter().sum::<f64>() / ms.len() as f64;
            println!(
                "ping {} min/avg/max {min:.2}/{avg:.2}/{max:.2} ms",
                id.short()
            );
        }
        Ok(_) => println!("ping {}: no replies requested", id.short()),
        Err(e) => println!("ping failed: {e}"),
    }
}

/// `host:port`, or the prefix of a discovered device's ID together with the
/// full ID the device reached must have.
async fn pair_addr(node: &Node, target: &str) -> Result<(SocketAddr, Option<DeviceId>)> {
    if let Ok(addr) = target.parse() {
        return Ok((addr, None));
    }
    if target.contains(':') {
        let addr = tokio::net::lookup_host(target)
            .await?
            .next()
            .with_context(|| format!("cannot resolve {target}"))?;
        return Ok((addr, None));
    }
    let id = node.resolve(target)?;
    let Some(addr) = node
        .discovered()
        .into_iter()
        .find(|d| d.id == id)
        .and_then(|d| d.addrs.first().copied())
    else {
        bail!("no address known for {}; use host:port", id.short());
    };
    Ok((addr, Some(id)))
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
}
