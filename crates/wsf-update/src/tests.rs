use std::collections::VecDeque;
use std::sync::Mutex;

use super::*;

pub(crate) const PACKAGE: &[u8] = include_bytes!("../tests/fixtures/package.bin");
pub(crate) const ASSET: &str = "workstation-fabric_0.2.0_x64-setup.exe";
pub(crate) const GOOD: &str = include_str!("../tests/fixtures/good.minisig");
const TAGGED: &str =
    "https://github.com/gabaeba/workstation-fabric/releases/download/v0.2.0/latest.json";
const ASSETS: &str =
    "https://release-assets.githubusercontent.com/github-production-release-asset/1?sp=r";

/// The throwaway test key of the fixtures (tests/fixtures/README.md).
pub(crate) fn key() -> &'static str {
    include_str!("../tests/fixtures/test.pub")
        .lines()
        .nth(1)
        .unwrap()
}

pub(crate) fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

pub(crate) fn temp_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "wsf-update-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Gives its answers in order, the last one again when they run out, and keeps what was
/// asked. No network, no time.
pub(crate) struct Script {
    answers: Mutex<VecDeque<Result<Response, String>>>,
    sent: Mutex<Vec<(String, Cap)>>,
}

impl Script {
    pub(crate) fn new<const N: usize>(answers: [Result<Response, String>; N]) -> Self {
        Self {
            answers: Mutex::new(answers.into()),
            sent: Mutex::default(),
        }
    }

    pub(crate) fn urls(&self) -> Vec<String> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.0.clone())
            .collect()
    }
}

impl Transport for Script {
    fn get(&self, url: &str, cap: Cap) -> Result<Response, String> {
        self.sent.lock().unwrap().push((url.to_string(), cap));
        let mut answers = self.answers.lock().unwrap();
        if answers.len() > 1 {
            answers.pop_front().unwrap()
        } else {
            answers.front().cloned().unwrap()
        }
    }
}

pub(crate) fn ok(body: &[u8]) -> Result<Response, String> {
    Ok(Response {
        status: 200,
        body: body.to_vec(),
        ..Response::default()
    })
}

fn status(status: u16) -> Result<Response, String> {
    Ok(Response {
        status,
        ..Response::default()
    })
}

fn to(location: &str) -> Result<Response, String> {
    Ok(Response {
        status: 302,
        location: Some(location.into()),
        body: Vec::new(),
    })
}

pub(crate) fn feed_of(version: &str, signatures: &[(&str, &str)]) -> Feed {
    Feed {
        version: version.into(),
        day: None,
        notes: String::new(),
        signatures: signatures
            .iter()
            .map(|(a, s)| (a.to_string(), s.to_string()))
            .collect(),
    }
}

fn feed_json(version: &str) -> Vec<u8> {
    serde_json::json!({
        "version": version,
        "pub_date": "2026-12-20T10:00:00Z",
        "notes": "Faster pairing.",
        "signatures": { ASSET: GOOD },
    })
    .to_string()
    .into_bytes()
}

/// A truncated or mispasted release key would refuse every file; only the verify job would
/// find it otherwise.
#[test]
fn the_built_in_key_is_a_minisign_public_key() {
    assert!(PublicKey::from_base64(PUBLIC_KEY).is_ok());
}

#[test]
fn only_plain_versions_and_file_names_make_an_address() {
    assert_eq!(
        package_url("0.2.0", ASSET).as_deref(),
        Some(
            "https://github.com/gabaeba/workstation-fabric/releases/download/v0.2.0/workstation-fabric_0.2.0_x64-setup.exe"
        )
    );
    assert_eq!(plain_version("10.0.123"), Some([10, 0, 123]));
    for version in [
        "0.2",
        "0.2.0.1",
        "v0.2.0",
        "0.02.0",
        "00.2.0",
        "0.2.0-beta",
        "0.2.0/../x",
        "+0.2.0",
        "0.+2.0",
        "0.2.",
        " 0.2.0",
        "",
    ] {
        assert_eq!(plain_version(version), None, "{version}");
        assert_eq!(package_url(version, "a.zip"), None, "{version}");
    }
    for asset in [
        "",
        ".hidden",
        "../latest.json",
        "a/b.zip",
        "a\\b.zip",
        "a?b",
        "a#b",
        "a b",
        "a%2Fb",
        "a:b",
        "ä.zip",
    ] {
        assert_eq!(package_url("0.2.0", asset), None, "{asset}");
    }
    assert!(package_url("0.2.0", "a-b_c.D9").is_some());
}

#[test]
fn only_a_plain_greater_version_is_an_update() {
    use Decision::*;
    for (installed, offered, want) in [
        ("0.1.1", "0.2.0", Newer),
        ("0.1.1", "0.1.2", Newer),
        ("0.9.9", "1.0.0", Newer),
        ("0.1.9", "0.1.10", Newer),
        ("0.1.1", "0.1.1", UpToDate),
        ("0.2.0", "0.1.1", NothingNewer),
        ("0.1.10", "0.1.9", NothingNewer),
        ("0.1.1", "0.2.0-rc.1", NothingNewer),
        ("0.1.1", "v0.2.0", NothingNewer),
        ("0.1.1", "0.2", NothingNewer),
        ("0.1.1", "00.2.0", NothingNewer),
        ("0.1.1", "", NothingNewer),
        ("0.1.1-dev", "0.2.0", NothingNewer),
    ] {
        assert_eq!(decide(installed, offered), want, "{installed} {offered}");
    }
}

#[test]
fn the_feed_is_read_into_a_version_day_notes_and_signatures() {
    let f = feed(
        br#"{"version":"0.2.0","pub_date":"2026-12-20T10:00:00Z",
             "notes":"Fixes.\r\n\u001b[31mred\u202e\u2067\u200f\u061c\tx\nmore","url":"https://example.com/x",
             "signatures":{"a.zip":"untrusted comment: x\nRU..."},"extra":[1,2]}"#,
    )
    .unwrap();
    assert_eq!(f.version, "0.2.0");
    assert_eq!(f.day.as_deref(), Some("2026-12-20"));
    assert_eq!(f.notes, "Fixes.\n[31mredx\nmore", "only the newlines stay");
    assert_eq!(f.signatures.len(), 1);
    // The address it names is not even kept.
    assert!(!format!("{f:?}").contains("example.com"));

    // Notes are cut at 8 KiB, between characters.
    let long = format!(
        r#"{{"version":"1.0.0","notes":"a{}","signatures":{{}}}}"#,
        "é".repeat(5000)
    );
    let notes = feed(long.as_bytes()).unwrap().notes;
    assert_eq!(notes.len(), 8191, "1 + 4095 two-byte characters");

    for (date, want) in [
        ("2026-12-20", Some("2026-12-20")),
        ("2026-12-20T10:00:00Z", Some("2026-12-20")),
        ("2026-12-2", None),
        ("2026/12/20", None),
        ("20261220", None),
        ("2026-12-20 10:00", None),
        ("2026-12-20\u{202e}", None),
        ("२०२६-12-20", None),
        ("", None),
    ] {
        let body = serde_json::json!({"version": "1.0.0", "pub_date": date, "signatures": {}});
        let f = feed(body.to_string().as_bytes()).unwrap();
        assert_eq!(f.day.as_deref(), want, "{date}");
    }
    let f = feed(br#"{"version":"1.0.0","signatures":{}}"#).unwrap();
    assert_eq!((f.day, f.notes.as_str()), (None, ""));
}

#[test]
fn a_feed_of_the_wrong_shape_or_size_is_refused() {
    let padded = |n: usize| {
        let head = r#"{"version":"1.0.0","signatures":{},"x":""}"#;
        let mut body = head.to_string();
        body.insert_str(head.len() - 2, &"a".repeat(n - head.len()));
        body
    };
    assert!(feed(padded(64 << 10).as_bytes()).is_ok(), "exactly 64 KiB");
    assert_eq!(
        feed(padded((64 << 10) + 1).as_bytes()).unwrap_err(),
        "the feed is larger than 64 KiB"
    );
    let signature = |n: usize| {
        format!(
            r#"{{"version":"1.0.0","signatures":{{"a.zip":"{}"}}}}"#,
            "a".repeat(n)
        )
    };
    assert!(feed(signature(1024).as_bytes()).is_ok(), "exactly 1 KiB");
    assert_eq!(
        feed(signature(1025).as_bytes()).unwrap_err(),
        r#"the feed's signature for "a.zip" is larger than 1 KiB"#
    );
    assert_eq!(
        feed(br#"{"version":"0.2.0-rc.1\u202e","signatures":{}}"#).unwrap_err(),
        r#"the feed's version "0.2.0-rc.1" is not x.y.z"#
    );
    for body in [
        r#"{"version":"0.2.0"}"#,
        r#"{"version":2,"signatures":{}}"#,
        r#"{"version":"0.2.0","signatures":["a"]}"#,
        r#"{"version":"0.2.0","signatures":{"a.zip":1}}"#,
        r#"{"version":"0.2.0","notes":["x"],"signatures":{}}"#,
        r#"{"version":"0.2.0","pub_date":1,"signatures":{}}"#,
        r#"{"version":"v0.2.0","signatures":{}}"#,
        r#"["0.2.0"]"#,
        "",
    ] {
        assert!(feed(body.as_bytes()).is_err(), "{body}");
    }
}

#[test]
fn the_feed_decides_and_a_missing_feed_is_no_information() {
    let cases: [(Result<Response, String>, &str); 8] = [
        (ok(&feed_json("0.2.0")), "newer"),
        (ok(&feed_json("0.1.1")), "up_to_date"),
        (ok(&feed_json("0.1.0")), "nothing_newer"),
        (status(404), "no_information"),
        (status(410), "no_information"),
        (status(500), "failed"),
        (ok(&feed_json("0.2.0-rc.1")), "failed"),
        (Err("dns error".into()), "failed"),
    ];
    for (answer, want) in cases {
        let net = Script::new([answer]);
        let got = serde_json::to_value(latest(&net, "0.1.1")).unwrap();
        assert_eq!(got["status"], want, "{got}");
        assert_eq!(*net.sent.lock().unwrap(), [(FEED.to_string(), FEED_CAP)]);
        if want == "newer" {
            assert_eq!(got["version"], "0.2.0");
            assert_eq!(got["day"], "2026-12-20");
            assert_eq!(got["notes"], "Faster pairing.");
            assert!(got.get("signatures").is_none(), "{got}");
        }
    }
    let failed = latest(&Script::new([status(503)]), "0.1.1");
    assert_eq!(
        failed,
        Latest::Failed {
            why: "HTTP 503".into()
        }
    );
}

/// The chain GitHub answered for a release file on 2026-12-18, then a path on the last host.
#[test]
fn redirects_lead_from_github_to_its_release_host_and_nowhere_else() {
    let net = Script::new([to(TAGGED), to(ASSETS), to("/again?x=1"), ok(b"{}")]);
    assert_eq!(fetch(&net, FEED, FEED_CAP).unwrap().body, b"{}");
    assert_eq!(
        net.urls(),
        [
            FEED,
            TAGGED,
            ASSETS,
            "https://release-assets.githubusercontent.com/again?x=1"
        ]
    );
    assert!(
        net.sent.lock().unwrap().iter().all(|s| s.1 == FEED_CAP),
        "the cap holds for every hop"
    );
    // Every status that redirects is followed; others are answers.
    for code in [301, 302, 303, 307, 308] {
        let moved = Response {
            status: code,
            location: Some(ASSETS.into()),
            body: Vec::new(),
        };
        let net = Script::new([Ok(moved), status(200)]);
        assert_eq!(fetch(&net, FEED, FEED_CAP).unwrap().status, 200, "{code}");
    }
    let net = Script::new([Ok(Response {
        status: 304,
        location: Some(ASSETS.into()),
        body: Vec::new(),
    })]);
    assert_eq!(fetch(&net, FEED, FEED_CAP).unwrap().status, 304);

    for (elsewhere, why) in [
        (
            "https://objects.githubusercontent.com/x",
            "redirected to objects.githubusercontent.com; not followed",
        ),
        (
            "http://release-assets.githubusercontent.com/x",
            "redirected to http://release-assets.githubusercontent.com; not followed",
        ),
        (
            "ftp://github.com/x",
            "redirected to ftp://github.com; not followed",
        ),
        (
            "https://github.com.example.com/x",
            "redirected to github.com.example.com; not followed",
        ),
        (
            "https://examplegithub.com/x",
            "redirected to examplegithub.com; not followed",
        ),
        (
            "https://github.com@example.com/x",
            "redirected to github.com@example.com; not followed",
        ),
        (
            "https://user@github.com/x",
            "redirected to user@github.com; not followed",
        ),
        (
            "https://github.com:8443/x",
            "redirected to github.com:8443; not followed",
        ),
        (
            "https://api.github.com/x",
            "redirected to api.github.com; not followed",
        ),
        (
            "https://github.com",
            "redirected to github.com; not followed",
        ),
        (
            "https://github.com?x",
            "redirected to github.com; not followed",
        ),
        ("//example.com/x", "redirected to example.com; not followed"),
        ("//github.com/x", "redirected to github.com; not followed"),
        ("x/y", "redirected to x; not followed"),
        (
            "/a b",
            "redirected to an address with spaces or control characters; not followed",
        ),
        (
            "/a\r\nb",
            "redirected to an address with spaces or control characters; not followed",
        ),
    ] {
        let net = Script::new([to(TAGGED), to(elsewhere), ok(b"{}")]);
        assert_eq!(fetch(&net, FEED, FEED_CAP).unwrap_err(), why, "{elsewhere}");
        assert_eq!(net.urls().len(), 2, "{elsewhere} was not asked");
    }
    let nowhere = Script::new([status(302), ok(b"{}")]);
    assert_eq!(
        fetch(&nowhere, FEED, FEED_CAP).unwrap_err(),
        "redirected without an address; not followed"
    );
    assert_eq!(nowhere.urls().len(), 1);

    let net = Script::new([to(TAGGED), to(ASSETS), to(TAGGED), to(ASSETS), ok(b"{}")]);
    assert_eq!(
        fetch(&net, FEED, FEED_CAP).unwrap_err(),
        "more than 3 redirects; not followed"
    );
    assert_eq!(net.urls().len(), 4, "the fourth redirect is not followed");
}

#[test]
fn the_first_marker_from_the_executable_names_the_install_kind() {
    let dir = temp_dir("marker");
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let exe = bin.join("wsf");
    let write = |path: &str, text: &str| {
        let path = bin.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };

    assert_eq!(install_kind(&exe).unwrap_err(), NOT_FROM_A_RELEASE);
    write("../Resources/install-kind", "app\n");
    assert_eq!(install_kind(&exe), Ok(Kind::App));
    write("../lib/wsf-app/install-kind", "appimage\r\n");
    assert_eq!(
        install_kind(&exe),
        Ok(Kind::AppImage),
        "the second place wins"
    );
    write("install-kind", "nsis");
    assert_eq!(install_kind(&exe), Ok(Kind::Nsis), "the first place wins");
    for word in ["deb", "rpm", "pacman", "archive", " archive\n"] {
        write("install-kind", word);
        assert_eq!(install_kind(&exe).map(Kind::id), Ok(word.trim()));
    }
    // The first marker found decides, even when it says nothing known.
    for unknown in [
        "",
        "NSIS",
        "msi",
        "nsis archive",
        "portable",
        "../nsis",
        "dmg",
    ] {
        write("install-kind", unknown);
        assert_eq!(
            install_kind(&exe).unwrap_err(),
            NOT_FROM_A_RELEASE,
            "{unknown}"
        );
    }
    // Only these three places count.
    std::fs::remove_file(bin.join("install-kind")).unwrap();
    std::fs::remove_file(bin.join("../lib/wsf-app/install-kind")).unwrap();
    std::fs::remove_file(bin.join("../Resources/install-kind")).unwrap();
    write("../install-kind", "archive");
    write("../lib/install-kind", "archive");
    write("lib/wsf-app/install-kind", "archive");
    assert_eq!(install_kind(&exe).unwrap_err(), NOT_FROM_A_RELEASE);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn each_install_kind_updates_from_its_own_release_file() {
    let download = |name: &str| Ok(Asset::Download { name: name.into() });
    let windows = "x86_64-pc-windows-msvc";
    let linux = "x86_64-unknown-linux-gnu";
    let arm = "aarch64-unknown-linux-gnu";
    let mac = "aarch64-apple-darwin";
    let expected = [
        (Kind::Nsis, windows, download("workstation-fabric_0.2.0_x64-setup.exe")),
        (
            Kind::Archive,
            windows,
            download("workstation-fabric-0.2.0-x86_64-pc-windows-msvc.zip"),
        ),
        (Kind::AppImage, linux, download("workstation-fabric_0.2.0_amd64.AppImage")),
        (
            Kind::Archive,
            linux,
            download("workstation-fabric-0.2.0-x86_64-unknown-linux-gnu.tar.gz"),
        ),
        (
            Kind::Deb,
            linux,
            Ok(Asset::Notice {
                manager: "apt",
                name: "workstation-fabric_0.2.0_amd64.deb".into(),
                url: "https://github.com/gabaeba/workstation-fabric/releases/download/v0.2.0/workstation-fabric_0.2.0_amd64.deb".into(),
                command: "sudo apt install ./workstation-fabric_0.2.0_amd64.deb".into(),
            }),
        ),
        (
            Kind::Rpm,
            linux,
            Ok(Asset::Notice {
                manager: "dnf",
                name: "workstation-fabric-0.2.0-1.x86_64.rpm".into(),
                url: "https://github.com/gabaeba/workstation-fabric/releases/download/v0.2.0/workstation-fabric-0.2.0-1.x86_64.rpm".into(),
                command: "sudo dnf install ./workstation-fabric-0.2.0-1.x86_64.rpm".into(),
            }),
        ),
        (
            Kind::Pacman,
            linux,
            Ok(Asset::Notice {
                manager: "pacman",
                name: "workstation-fabric-0.2.0-1-x86_64.pkg.tar.zst".into(),
                url: "https://github.com/gabaeba/workstation-fabric/releases/download/v0.2.0/workstation-fabric-0.2.0-1-x86_64.pkg.tar.zst".into(),
                command: "sudo pacman -U ./workstation-fabric-0.2.0-1-x86_64.pkg.tar.zst".into(),
            }),
        ),
        (
            Kind::Archive,
            arm,
            download("workstation-fabric-0.2.0-aarch64-unknown-linux-gnu.tar.gz"),
        ),
        (Kind::App, mac, download("workstation-fabric_0.2.0_aarch64.app.tar.gz")),
        (
            Kind::Archive,
            mac,
            download("workstation-fabric-0.2.0-aarch64-apple-darwin.tar.gz"),
        ),
    ];
    let mut checked = 0;
    for target in [windows, linux, arm, mac, "", "riscv64gc-unknown-linux-gnu"] {
        for kind in Kind::ALL {
            let got = asset(kind, target, "0.2.0");
            match expected.iter().find(|(k, t, _)| *k == kind && *t == target) {
                Some((_, _, want)) => assert_eq!(&got, want, "{kind:?} on {target}"),
                None => {
                    let on = if target.is_empty() {
                        "this system"
                    } else {
                        target
                    };
                    assert_eq!(
                        got.unwrap_err(),
                        format!(
                            "there is no {} release file for {on}; updates are unavailable",
                            kind.title()
                        ),
                        "{kind:?} on {target}"
                    );
                }
            }
            checked += 1;
        }
    }
    assert_eq!(checked, 42);
    assert_eq!(
        asset(Kind::Nsis, windows, "0.2.0"),
        download("workstation-fabric_0.2.0_x64-setup.exe")
    );
    assert_eq!(
        serde_json::to_value(Kind::AppImage).unwrap(),
        "appimage",
        "the JSON word is the marker's"
    );
}

/// Every file the updater asks for, the release tool publishes under that name, and every
/// marker word the release tool writes is a kind the updater knows.
#[test]
fn the_release_tool_publishes_every_file_the_updater_asks_for() {
    let published = xtask::asset_names("0.2.0");
    let mut asked = 0;
    for target in xtask::TARGETS.iter().map(|t| t.triple) {
        for kind in Kind::ALL {
            let name = match asset(kind, target, "0.2.0") {
                Ok(Asset::Download { name } | Asset::Notice { name, .. }) => name,
                Err(_) => continue,
            };
            assert!(published.contains(&name), "{name} is not published");
            asked += 1;
        }
    }
    assert_eq!(asked, 10);
    assert!(Kind::from_id("archive").is_some(), "the archives' marker");
    for installer in xtask::TARGETS.iter().flat_map(|t| t.installers) {
        assert!(
            Kind::from_id(installer.kind).is_some(),
            "{}",
            installer.kind
        );
    }
}

#[test]
fn only_the_signed_file_with_its_own_name_passes() {
    let signed = feed_of("0.2.0", &[(ASSET, GOOD)]);
    assert_eq!(verify(&signed, ASSET, PACKAGE, key()), Ok(()));

    let refused = |f: &Feed, bytes: &[u8], key: &str| verify(f, ASSET, bytes, key).unwrap_err();
    let one = |sig: &str| feed_of("0.2.0", &[(ASSET, sig)]);

    assert_eq!(refused(&signed, PACKAGE, ""), NO_KEY);
    assert_eq!(
        refused(
            &feed_of(
                "0.2.0",
                &[("workstation-fabric_0.2.0_amd64.AppImage", GOOD)]
            ),
            PACKAGE,
            key()
        ),
        format!("the release does not sign {ASSET}")
    );
    let mut changed = PACKAGE.to_vec();
    changed[0] ^= 1;
    assert_eq!(
        refused(&signed, &changed, key()),
        format!("{ASSET} does not match its signature")
    );
    assert_eq!(
        refused(&signed, &PACKAGE[..PACKAGE.len() - 1], key()),
        format!("{ASSET} does not match its signature")
    );
    // The trusted comment is signed too: changing it breaks the signature.
    let renamed = GOOD.replace(
        "trusted comment: file:workstation-fabric_0.2.0_x64-setup.exe",
        "trusted comment: file:workstation-fabric_0.2.0_x64-setup.exe\tnew",
    );
    assert_ne!(renamed, GOOD);
    assert_eq!(
        refused(&one(&renamed), PACKAGE, key()),
        format!("{ASSET} does not match its signature")
    );
    assert_eq!(
        refused(&one(&fixture("other-key.minisig")), PACKAGE, key()),
        format!("{ASSET} was signed by another key")
    );
    for (other, comment) in [
        (
            "other-format.minisig",
            "file:workstation-fabric-0.2.0-x86_64-pc-windows-msvc.zip",
        ),
        (
            "other-version.minisig",
            "file:workstation-fabric_0.1.9_x64-setup.exe",
        ),
    ] {
        assert_eq!(
            refused(&one(&fixture(other)), PACKAGE, key()),
            format!("the signature is for {comment:?}, not for {ASSET}")
        );
    }
    let e = refused(&one(&fixture("default-comment.minisig")), PACKAGE, key());
    assert!(
        e.starts_with("the signature is for \"timestamp:") && e.contains("file:package.bin"),
        "{e}"
    );
    // A comment with control and bidi characters is shown without them, cut at 200 bytes.
    let e = refused(&one(&fixture("odd-comment.minisig")), PACKAGE, key());
    let shown = format!("file:{ASSET}[31m");
    let shown = format!("{shown}{}", "x".repeat(200 - shown.len()));
    assert_eq!(
        e,
        format!("the signature is for {shown:?}, not for {ASSET}")
    );
    // A legacy signature is good, but not in the form the updater accepts.
    let legacy = fixture("legacy.minisig");
    let pk = PublicKey::from_base64(key()).unwrap();
    assert!(
        pk.verify(PACKAGE, &Signature::decode(&legacy).unwrap(), true)
            .is_ok()
    );
    assert_eq!(
        refused(&one(&legacy), PACKAGE, key()),
        format!("{ASSET} is signed in a form this copy does not accept")
    );
    // An algorithm minisign-verify does not know.
    let unknown = GOOD.replacen("RUQ", "RXQ", 1);
    assert_eq!(
        refused(&one(&unknown), PACKAGE, key()),
        format!("the signature for {ASSET} is unreadable")
    );
    assert_eq!(
        refused(&one("untrusted comment: x\nnot base64"), PACKAGE, key()),
        format!("the signature for {ASSET} is unreadable")
    );
    assert!(refused(&signed, PACKAGE, "RWQ").starts_with("the signing key built into"));
}

#[test]
fn a_download_is_returned_only_after_its_signature_passed() {
    let signed = feed_of("0.2.0", &[(ASSET, GOOD)]);
    let url = "https://github.com/gabaeba/workstation-fabric/releases/download/v0.2.0/workstation-fabric_0.2.0_x64-setup.exe";
    let net = Script::new([to(ASSETS), ok(PACKAGE)]);
    assert_eq!(download(&net, &signed, ASSET, key()).unwrap(), PACKAGE);
    assert_eq!(
        *net.sent.lock().unwrap(),
        [(url.to_string(), FILE_CAP), (ASSETS.to_string(), FILE_CAP)]
    );

    let changed = Script::new([ok(b"workstation-fabric test packagf\n")]);
    assert_eq!(
        download(&changed, &signed, ASSET, key()).unwrap_err(),
        format!("{ASSET} does not match its signature")
    );
    let missing = Script::new([status(404)]);
    assert_eq!(
        download(&missing, &signed, ASSET, key()).unwrap_err(),
        format!("{ASSET}: HTTP 404")
    );
    let too_big = Script::new([Err(FILE_CAP.too_large())]);
    assert_eq!(
        download(&too_big, &signed, ASSET, key()).unwrap_err(),
        "the answer is larger than 128 MiB"
    );

    // Without a key, a signature or an address nothing is asked.
    let net = Script::new([ok(PACKAGE)]);
    assert_eq!(download(&net, &signed, ASSET, "").unwrap_err(), NO_KEY);
    let other = "workstation-fabric_0.2.0_amd64.AppImage";
    assert_eq!(
        download(&net, &signed, other, key()).unwrap_err(),
        format!("the release does not sign {other}")
    );
    let odd = feed_of("0.2.0", &[("../x", GOOD)]);
    assert!(download(&net, &odd, "../x", key()).is_err());
    assert!(net.urls().is_empty());
}

#[test]
fn the_report_names_the_file_or_why_there_is_none() {
    let dir = temp_dir("report");
    let exe = dir.join("wsf.exe");
    let newer = || Script::new([ok(&feed_json("99.0.0"))]);
    let r = report(&newer(), &exe, key());
    assert_eq!((r.installed, &r.kind, &r.asset), (INSTALLED, &None, &None));
    assert_eq!(r.unavailable.as_deref(), Some(NOT_FROM_A_RELEASE));
    assert!(matches!(r.latest, Latest::Newer(ref f) if f.version == "99.0.0"));
    assert!(r.installable().is_none());

    let kind = |word: &str| std::fs::write(dir.join("install-kind"), word).unwrap();
    kind("archive");
    let want = asset(Kind::Archive, TARGET, "99.0.0");
    let r = report(&newer(), &exe, key());
    assert_eq!(
        (r.kind, &r.asset),
        (Some(Kind::Archive), &want.clone().ok())
    );
    assert_eq!(r.unavailable, want.clone().err());
    let installs = r.installable().map(|(f, k)| (f.version.clone(), k));
    let expected = want.is_ok().then(|| ("99.0.0".to_string(), Kind::Archive));
    assert_eq!(installs, expected);
    let r = report(&newer(), &exe, "");
    assert_eq!(r.unavailable, Some(want.err().unwrap_or(NO_KEY.into())));
    assert!(r.installable().is_none(), "no key, no install");
    let same = report(&Script::new([ok(&feed_json(INSTALLED))]), &exe, key());
    assert!(matches!(same.latest, Latest::UpToDate { .. }));
    assert_eq!(same.asset, None);
    assert!(same.installable().is_none(), "up to date");
    let none = report(&Script::new([status(404)]), &exe, key());
    assert_eq!(none.latest, Latest::NoInformation);

    // apt installs a `.deb`, so it needs no key.
    kind("deb");
    let deb = report(&newer(), &exe, "");
    assert!(deb.installable().is_none());
    if TARGET == "x86_64-unknown-linux-gnu" {
        assert!(matches!(deb.asset, Some(Asset::Notice { .. })));
        assert_eq!(deb.unavailable, None);
    }
    // The `.deb` notice is never something to install, whatever else the report says.
    let notice = Report {
        asset: asset(Kind::Deb, "x86_64-unknown-linux-gnu", "99.0.0").ok(),
        kind: Some(Kind::Deb),
        unavailable: None,
        ..report(&newer(), &exe, key())
    };
    assert!(matches!(notice.asset, Some(Asset::Notice { .. })));
    assert!(notice.installable().is_none());

    let json = serde_json::to_value(report(&newer(), &exe, "")).unwrap();
    assert_eq!(json["installed"], INSTALLED);
    assert_eq!(json["kind"], "deb");
    assert_eq!(json["latest"]["status"], "newer");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The feed the release tool writes is the feed the updater reads.
#[test]
fn the_release_tools_feed_reads_back_unchanged() {
    let signatures = vec![
        (ASSET.to_string(), GOOD.to_string()),
        (
            "workstation-fabric_0.2.0_amd64.deb".to_string(),
            fixture("other-format.minisig"),
        ),
    ];
    let notes = "Added\n- Faster pairing: \"quoted\" \\ é";
    let text = xtask::feed_json("0.2.0", &xtask::utc_time(1_797_634_075), notes, &signatures);
    let f = feed(text.as_bytes()).unwrap();
    assert_eq!(f.version, "0.2.0");
    assert_eq!(f.day.as_deref(), Some("2026-12-18"));
    assert_eq!(f.notes, notes);
    assert_eq!(f.signatures, signatures.into_iter().collect());
    assert_eq!(verify(&f, ASSET, PACKAGE, key()), Ok(()));
}
