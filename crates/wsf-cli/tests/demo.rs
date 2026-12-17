//! Drives two `wsf run` processes through the Phase 1 demo on loopback:
//! pair, connect, ping, restart, reconnect, unpair.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(20);

struct Wsf {
    name: &'static str,
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<String>,
    seen: Vec<String>,
}

impl Wsf {
    fn start(name: &'static str, home: &Path, bind: &str) -> Wsf {
        let mut child = Command::new(env!("CARGO_BIN_EXE_wsf"))
            .arg("--home")
            .arg(home)
            .args([
                "run",
                "--bind",
                bind,
                "--name",
                name,
                "--no-discovery",
                "--no-inject",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start wsf");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Wsf {
            name,
            child,
            stdin,
            lines,
            seen: Vec::new(),
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// Waits for a line starting with `prefix` and returns it.
    fn expect(&mut self, prefix: &str) -> String {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    self.seen.push(line.clone());
                    if line.starts_with(prefix) {
                        return line;
                    }
                }
                Err(_) => panic!(
                    "{}: no line starting with {prefix:?}; output so far:\n{}",
                    self.name,
                    self.seen.join("\n")
                ),
            }
        }
    }

    /// Reads the startup lines: returns (address, full id, short id).
    fn startup(&mut self) -> (String, String, String) {
        let addr = self.expect("listening ")["listening ".len()..].to_string();
        let id = self.expect("id ")[3..]
            .split(' ')
            .next()
            .unwrap()
            .to_string();
        let short = id[..16].to_string();
        (addr, id, short)
    }

    fn quit(mut self) {
        self.send("quit");
        self.expect("stopped");
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "{} exited with {status}", self.name);
                return;
            }
            assert!(Instant::now() < deadline, "{} did not exit", self.name);
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Wsf {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn temp_home(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wsf-demo-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn two_nodes_pair_ping_restart_unpair() {
    let (home_a, home_b) = (temp_home("a"), temp_home("b"));
    let mut a = Wsf::start("alpha", &home_a, "127.0.0.1:0");
    let mut b = Wsf::start("beta", &home_b, "127.0.0.1:0");
    let (_, _, a_short) = a.startup();
    let (b_addr, _, b_short) = b.startup();

    b.send("accept 30");
    b.expect("pairing window open");
    a.send(&format!("pair {b_addr}"));
    let code_a = a.expect("code ");
    let code_b = b.expect("code ");
    assert_eq!(code_a[5..12], code_b[5..12], "{code_a} / {code_b}");
    a.send("y");
    b.send("y");
    a.expect(&format!("pairing succeeded with {b_short}"));
    b.expect(&format!("pairing succeeded with {a_short}"));
    a.expect(&format!("connected {b_short} beta"));
    b.expect(&format!("connected {a_short} alpha"));

    a.send(&format!("ping {b_short} 3"));
    a.expect(&format!("ping {b_short} min/avg/max"));

    // Restart B on the same home and port: A reconnects on its own.
    b.quit();
    a.expect(&format!("disconnected {b_short}"));
    let mut b = Wsf::start("beta", &home_b, &b_addr);
    let (b_addr2, _, b_short2) = b.startup();
    assert_eq!(
        (b_addr2.as_str(), b_short2.as_str()),
        (b_addr.as_str(), b_short.as_str())
    );
    a.expect(&format!("connected {b_short} beta"));
    b.expect(&format!("connected {a_short} alpha"));

    a.send(&format!("unpair {b_short}"));
    a.expect(&format!("unpaired {b_short}"));
    a.expect(&format!("disconnected {b_short}"));
    b.expect(&format!("unpaired {a_short} by peer"));
    b.expect(&format!("disconnected {a_short}"));
    a.send("peers");
    a.expect("no paired devices");

    a.quit();
    b.quit();
    let _ = std::fs::remove_dir_all(home_a);
    let _ = std::fs::remove_dir_all(home_b);
}
