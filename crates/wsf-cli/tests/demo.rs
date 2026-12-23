//! Drives two `wsf run` processes on loopback: the Phase 1 demo (pair,
//! connect, ping, restart, reconnect, unpair) and a test display.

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
        Wsf::start_with(name, home, bind, &[])
    }

    fn start_with(name: &'static str, home: &Path, bind: &str, args: &[&str]) -> Wsf {
        let mut child = Command::new(env!("CARGO_BIN_EXE_wsf"))
            .env("WSF_KEY_STORE", "file")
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
            .args(args)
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

    /// For a line that comes once and maybe before the last one waited for: the
    /// end of a command and the events of the node are printed in any order.
    fn expect_once(&mut self, prefix: &str) {
        if !self.seen.iter().any(|line| line.starts_with(prefix)) {
            self.expect(prefix);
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

/// An empty home whose services leave the keyboard and mouse of whoever runs
/// the tests alone.
fn temp_home(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wsf-demo-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("service.json"), r#"{"kvm":false}"#).unwrap();
    dir
}

/// Pairs `a` with `b`, which listens on `b_addr`, and waits until both are
/// connected. The ids are the short ones.
fn pair((a, a_id): (&mut Wsf, &str), (b, b_id): (&mut Wsf, &str), b_addr: &str) {
    b.send("accept 30");
    b.expect("pairing window open");
    a.send(&format!("pair {b_addr}"));
    let code_a = a.expect("code ");
    let code_b = b.expect("code ");
    assert_eq!(code_a[5..12], code_b[5..12], "{code_a} / {code_b}");
    a.send("y");
    b.send("y");
    a.expect(&format!("pairing succeeded with {b_id}"));
    b.expect(&format!("pairing succeeded with {a_id}"));
    a.expect_once(&format!("connected {b_id} {}", b.name));
    b.expect_once(&format!("connected {a_id} {}", a.name));
}

/// The viewer asks `displays` until it counts shown frames: there is no event
/// for a frame.
fn expect_frames(viewer: &mut Wsf) {
    let deadline = Instant::now() + WAIT;
    loop {
        viewer.send("displays");
        viewer.expect("  measured:");
        let frames = viewer.expect("             frames:");
        if !frames.contains(" 0 shown") {
            return;
        }
        assert!(Instant::now() < deadline, "no frames: {frames}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Works without a screen: `--test-display` makes one up then.
#[test]
fn a_test_display_is_streamed_between_two_nodes() {
    let (home_a, home_b) = (temp_home("view-a"), temp_home("view-b"));
    let mut viewer = Wsf::start_with("alpha", &home_a, "127.0.0.1:0", &["--test-display"]);
    let mut source = Wsf::start_with("beta", &home_b, "127.0.0.1:0", &["--test-display"]);
    let (_, _, viewer_id) = viewer.startup();
    let (addr, _, source_id) = source.startup();
    pair((&mut viewer, &viewer_id), (&mut source, &source_id), &addr);
    // The peer's screens tell that both have read their own.
    viewer.expect_once(&format!("screens {source_id} 1: "));
    source.expect_once(&format!("screens {viewer_id} 1: "));

    viewer.send(&format!("view {source_id} on 1 320x200@30"));
    viewer.expect(&format!(
        "not showing a display of {source_id} beta: refused: not allowed"
    ));
    source.send(&format!("allow {viewer_id} extend"));
    source.expect(&format!(
        "{viewer_id} alpha is viewing a virtual display of this device (320x200 at 30 Hz"
    ));
    viewer.expect(&format!("showing a virtual display of {source_id} beta"));
    expect_frames(&mut viewer);
    source.send("displays");
    source.expect(&format!(
        "a virtual display of this device (320x200+0+0@100%) viewed by {viewer_id} alpha: running"
    ));
    source.expect("  measured:");
    source.send("peers");
    source.expect(&format!("{viewer_id} alpha connected"));

    viewer.send("unview 1");
    viewer.expect(&format!(
        "not showing a display of {source_id} beta: stopped"
    ));
    source.expect(&format!(
        "{viewer_id} alpha stopped viewing a display of this device: stopped by the viewer"
    ));
    source.send("displays");
    source.expect("no displays");

    // A screen of the peer, and the permission is withdrawn.
    source.send(&format!("allow {viewer_id} view"));
    viewer.send(&format!("view {source_id} on 1 screen 1"));
    source.expect(&format!(
        "{viewer_id} alpha is viewing a screen of this device"
    ));
    source.send(&format!("deny {viewer_id} view"));
    source.expect(&format!("{viewer_id} alpha stopped viewing"));
    viewer.expect(&format!(
        "not showing a display of {source_id} beta: ended by peer: permission withdrawn"
    ));

    viewer.quit();
    source.quit();
    let _ = std::fs::remove_dir_all(home_a);
    let _ = std::fs::remove_dir_all(home_b);
}

/// The listener asks `audio` until it counts received frames: there is no
/// event for a frame.
fn expect_sound(listener: &mut Wsf) {
    let deadline = Instant::now() + WAIT;
    loop {
        listener.send("audio");
        let counters = listener.expect("  received ");
        if !counters.starts_with("  received 0,") {
            return;
        }
        assert!(Instant::now() < deadline, "nothing received: {counters}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Works without a sound device: `--test-audio` sends tones and only counts
/// what it plays.
#[test]
fn a_test_tone_is_heard_between_two_nodes() {
    let (home_a, home_b) = (temp_home("hear-a"), temp_home("hear-b"));
    let mut listener = Wsf::start_with("alpha", &home_a, "127.0.0.1:0", &["--test-audio"]);
    let mut source = Wsf::start_with("beta", &home_b, "127.0.0.1:0", &["--test-audio"]);
    let (_, _, listener_id) = listener.startup();
    let (addr, _, source_id) = source.startup();
    pair(
        (&mut listener, &listener_id),
        (&mut source, &source_id),
        &addr,
    );

    listener.send(&format!("listen {source_id}"));
    listener.expect(&format!(
        "not playing the sound of {source_id} beta: refused: not allowed"
    ));
    source.send(&format!("allow {listener_id} audio"));
    source.expect(&format!(
        "{listener_id} alpha is listening to the sound of this device (Opus stereo 128 kbit/s)"
    ));
    listener.expect(&format!(
        "playing the sound of {source_id} beta (Opus stereo 128 kbit/s)"
    ));
    expect_sound(&mut listener);
    listener.send(&format!("mute {source_id}"));
    listener.send("audio");
    listener.expect(&format!(
        "sound of {source_id} beta played on the speakers: running, Opus stereo 128 kbit/s, volume 100, muted"
    ));
    listener.expect("speakers: open, ");
    listener.expect("virtual microphone: ready");
    // Another destination restarts the stream there, still muted.
    listener.send(&format!("listen {source_id} audio virtual-mic"));
    listener.expect(&format!(
        "not playing the sound of {source_id} beta: moved to another destination"
    ));
    listener.expect(&format!(
        "playing the sound of {source_id} beta (Opus stereo 128 kbit/s)"
    ));
    listener.send("audio");
    listener.expect(&format!(
        "sound of {source_id} beta played on the virtual microphone: running, Opus stereo 128 kbit/s, volume 100, muted"
    ));
    listener.expect("virtual-mic: open, ");
    source.send("audio");
    source.expect(&format!(
        "sound of this device heard by {listener_id} alpha: running"
    ));

    source.send(&format!("deny {listener_id} audio"));
    source.expect(&format!(
        "{listener_id} alpha stopped listening to the sound of this device: permission withdrawn"
    ));
    listener.expect(&format!(
        "not playing the sound of {source_id} beta: ended by peer: permission withdrawn"
    ));
    listener.quit();
    source.quit();
    let _ = std::fs::remove_dir_all(home_a);
    let _ = std::fs::remove_dir_all(home_b);
}

/// `wsf console` in the given home; returns success, stdout and stderr.
fn console(home: &Path, words: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_wsf"))
        .arg("--home")
        .arg(home)
        .arg("console")
        .args(words)
        .stdin(Stdio::null())
        .output()
        .expect("run wsf console");
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    (out.status.success(), text(out.stdout), text(out.stderr))
}

#[test]
fn console_commands_reach_a_service() {
    let home = temp_home("service");
    let (ok, _, err) = console(&home, &["status"]);
    assert!(!ok && err.contains("start it with `wsf restart`"), "{err}");

    let mut service = Command::new(env!("CARGO_BIN_EXE_wsf"))
        .env("WSF_KEY_STORE", "file")
        .arg("--home")
        .arg(&home)
        .args([
            "service",
            "--bind",
            "127.0.0.1:0",
            "--no-discovery",
            "--no-inject",
            "--test-display",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start wsf service");
    // The control channel is open once the ID is printed.
    let mut lines = BufReader::new(service.stdout.take().unwrap()).lines();
    let id = loop {
        let line = lines.next().expect("service output").unwrap();
        if let Some(rest) = line.strip_prefix("id ") {
            break rest.split(' ').next().unwrap().to_string();
        }
    };
    std::thread::spawn(move || lines.for_each(drop));

    let (ok, out, err) = console(&home, &["status"]);
    assert!(ok, "{err}");
    assert!(out.starts_with(&format!("id {id} ")), "{out}");
    let (ok, _, err) = console(&home, &["no-such-command"]);
    assert!(!ok && err.contains("unknown command"), "{err}");

    let (ok, _, err) = console(&home, &["shutdown"]);
    assert!(ok, "{err}");
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(status) = service.try_wait().unwrap() {
            assert!(status.success(), "the service exited with {status}");
            break;
        }
        if Instant::now() > deadline {
            let _ = service.kill();
            panic!("the service did not exit");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = std::fs::remove_dir_all(home);
}

/// A service that `wsf restart` started in the background; stopped when this is dropped.
struct Background(PathBuf);

impl Background {
    fn start(tag: &str) -> Background {
        let service = Background(temp_home(tag));
        let (code, out, err) = service.restart();
        assert_eq!(code, Some(0), "{err}");
        assert!(out.starts_with("started: "), "{out}");
        service
    }

    fn restart(&self) -> (Option<i32>, String, String) {
        let options = ["--bind", "127.0.0.1:0", "--no-discovery", "--no-inject"];
        let words = [&["restart"], &options[..], &["--test-display"]].concat();
        wsf(&self.0, &words)
    }

    /// `wsf console <words>` with `input` on its standard input.
    fn console_with(&self, words: &[&str], input: &str) -> std::process::Child {
        let mut child = Command::new(env!("CARGO_BIN_EXE_wsf"))
            .arg("--home")
            .arg(&self.0)
            .arg("console")
            .args(words)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("run wsf console");
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.as_bytes()).unwrap();
        child
    }

    fn says(&self, words: &[&str]) -> String {
        let (ok, out, err) = console(&self.0, words);
        assert!(ok, "{words:?}: {err}");
        out
    }

    fn fails(&self, words: &[&str]) -> String {
        let (ok, out, err) = console(&self.0, words);
        assert!(!ok, "{words:?}: {out}");
        err
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        let _ = console(&self.0, &["shutdown"]);
        let deadline = Instant::now() + WAIT;
        while std::fs::remove_dir_all(&self.0).is_err() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// What the app shows a moment later, one command on the command line waits for and says, with
/// an exit code that tells whether it worked.
#[test]
fn one_command_says_how_it_ended() {
    let (a, b) = (Background::start("one-a"), Background::start("one-b"));
    let word = |text: &str, line: &str| {
        let found = text.lines().find_map(|l| l.strip_prefix(line));
        found.unwrap().split(' ').next().unwrap().to_string()
    };
    let status = b.says(&["status"]);
    let (b_id, b_addr) = (word(&status, "id "), word(&status, "listening "));

    // Each shows the code and asks. The window has to be open before the other asks.
    let accepting = b.console_with(&["accept", "30"], "y\n");
    let deadline = Instant::now() + WAIT;
    let paired = loop {
        let asked = a.console_with(&["pair", &b_addr], "y\n");
        let asked = asked.wait_with_output().unwrap();
        if asked.status.success() || Instant::now() > deadline {
            break asked;
        }
    };
    for done in [paired, accepting.wait_with_output().unwrap()] {
        let out = String::from_utf8_lossy(&done.stdout).into_owned();
        assert!(done.status.success(), "{out}");
        assert!(out.contains("does it match the other device?"), "{out}");
        assert!(out.contains("pairing succeeded with "), "{out}");
    }

    let ping = a.says(&["ping", &b_id, "2"]);
    assert_eq!(ping.lines().count(), 3, "{ping}");
    assert!(ping.contains(" min/avg/max "), "{ping}");
    let refused = a.fails(&["control", &b_id]);
    assert!(refused.contains("cannot control "), "{refused}");

    // Refused, then allowed: the assignment stays and starts by itself.
    let refused = a.fails(&["view", &b_id, "on", "1"]);
    assert!(
        refused.contains("It is tried again until `unview 1`"),
        "{refused}"
    );
    let a_id = word(&a.says(&["status"]), "id ");
    b.says(&["allow", &a_id, "extend"]);
    let shown = a.says(&["view", &b_id, "on", "1"]);
    assert!(
        shown.starts_with("showing a virtual display of "),
        "{shown}"
    );

    let file = a.0.join("a note.txt");
    std::fs::write(&file, "hello").unwrap();
    let send = ["file", "send", &b_id, file.to_str().unwrap()];
    let refused = a.fails(&send);
    assert!(refused.contains("refused a note.txt"), "{refused}");
    b.says(&["allow", &a_id, "files"]);
    let folder = b.0.join("received files");
    std::fs::create_dir(&folder).unwrap();
    b.says(&["file", "folder", folder.to_str().unwrap()]);
    let sent = a.says(&send);
    assert!(sent.contains(": sent a note.txt to "), "{sent}");
    assert_eq!(std::fs::read(folder.join("a note.txt")).unwrap(), b"hello");

    let report = a.says(&["diagnostics"]);
    assert!(
        report.starts_with("Workstation Fabric report\n"),
        "{report}"
    );
    assert!(
        report.contains(" files file 2: sent a note.txt to "),
        "{report}"
    );

    // The pairing and the saved settings outlive a restart.
    a.says(&["settings", "discovery", "off"]);
    let (code, out, err) = a.restart();
    assert_eq!(code, Some(0), "{err}");
    assert!(out.starts_with("restarted: "), "{out}");
    assert!(
        a.says(&["settings"])
            .contains("in effect now: kvm off, inject off, discovery off")
    );
    let unpaired = b.says(&["unpair", &a_id]);
    assert!(unpaired.starts_with("unpaired "), "{unpaired}");
}

#[test]
fn help_needs_no_service() {
    let home = temp_home("help");
    let (ok, out, err) = console(&home, &["help", "view"]);
    assert!(ok, "{err}");
    assert!(out.contains("Example: view "), "{out}");
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn two_nodes_pair_ping_restart_unpair() {
    let (home_a, home_b) = (temp_home("a"), temp_home("b"));
    let mut a = Wsf::start("alpha", &home_a, "127.0.0.1:0");
    let mut b = Wsf::start("beta", &home_b, "127.0.0.1:0");
    let (_, _, a_short) = a.startup();
    let (b_addr, _, b_short) = b.startup();
    pair((&mut a, &a_short), (&mut b, &b_short), &b_addr);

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

    a.send(&format!("keymap {b_short} use ctrl-is-command"));
    a.expect(&format!("key map for {b_short} beta:"));
    a.send("keymap");
    a.expect(&format!("{b_short} beta 3 keys changed, fkeys plain"));

    // A context with a device that does not allow contexts.
    a.send("context save Desk setup");
    a.expect("context Desk setup: this device: saved this device's setup: 1 key map");
    a.expect("context Desk setup: beta: not allowed;");
    a.send("context show desk setup");
    a.expect("context Desk setup, ID ");
    a.expect(&format!("devices: {b_short} beta"));
    a.expect("  key map for beta");

    a.send(&format!("unpair {b_short}"));
    a.expect(&format!("unpaired {b_short}"));
    a.expect(&format!("disconnected {b_short}"));
    b.expect(&format!("unpaired {a_short} by peer"));
    b.expect(&format!("disconnected {a_short}"));
    a.send("peers");
    a.expect("no paired devices");
    a.send("context show Desk setup");
    a.expect("devices: none besides this one");
    a.expect("switching to it removes everything set here");

    a.quit();
    b.quit();
    let _ = std::fs::remove_dir_all(home_a);
    let _ = std::fs::remove_dir_all(home_b);
}

/// `wsf` in the given home with the key kept in files; returns the exit
/// code, stdout and stderr.
fn wsf(home: &Path, words: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_wsf"))
        .env("WSF_KEY_STORE", "file")
        .arg("--home")
        .arg(home)
        .args(words)
        .stdin(Stdio::null())
        .output()
        .expect("run wsf");
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    (out.status.code(), text(out.stdout), text(out.stderr))
}

#[test]
fn an_unreadable_key_stops_the_service_with_code_3_until_a_reset() {
    let home = temp_home("key");
    let (code, out, _) = wsf(&home, &["id"]);
    assert_eq!(code, Some(0));
    assert!(out.contains("key   a file in the home"), "{out}");
    let id = out.lines().next().unwrap().to_string();
    // The key went to a store that this process does not use.
    std::fs::remove_file(home.join("identity.key")).unwrap();
    std::fs::write(home.join("identity.key.where"), "dpapi\n").unwrap();
    let service = ["service", "--bind", "127.0.0.1:0", "--no-discovery"];
    let (code, _, err) = wsf(&home, &service);
    assert_eq!(code, Some(3), "{err}");
    assert_eq!(
        err.trim_end().lines().last(),
        Some(
            "cannot read the identity key from the Windows data protection (DPAPI): \
             this process does not use it"
        )
    );

    let (code, out, _) = wsf(&home, &["identity", "reset"]);
    assert_eq!(code, Some(0));
    assert!(out.contains("--yes"), "{out}");
    assert!(
        home.join("identity.key.where").exists(),
        "nothing without --yes"
    );
    let (code, _, err) = wsf(&home, &["identity", "reset", "--yes"]);
    assert_eq!(code, Some(0), "{err}");
    let (code, out, _) = wsf(&home, &["id"]);
    assert_eq!(code, Some(0));
    assert_ne!(out.lines().next().unwrap(), id, "a new identity");
    let _ = std::fs::remove_dir_all(home);
}
