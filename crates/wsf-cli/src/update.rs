//! `wsf update`: whether a newer release exists, which of its files replaces this copy, and,
//! with consent, installing it. It reads GitHub only, and only when run.

use std::fmt::Write;
use std::fs::File;
use std::io::{BufRead, IsTerminal};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tokio::time::{Instant, sleep};
use wsf_update::install::{self, Installed};
use wsf_update::{Asset, Feed, Https, Kind, Latest, Report};

/// How long the background service may take to stop.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_millis(100);

/// Whether `wsf update` may install.
#[derive(Debug, PartialEq, Eq)]
enum Consent {
    Given,
    Ask,
    Refused,
}

/// `--yes` installs; without it only a question on a terminal can, and `--json` never asks.
fn consent(yes: bool, json: bool, terminal: bool) -> Consent {
    match (yes, json, terminal) {
        (true, _, _) => Consent::Given,
        (false, false, true) => Consent::Ask,
        _ => Consent::Refused,
    }
}

/// Asks `question` on the terminal. Only a clear yes counts.
fn confirmed(
    question: &str,
    input: &mut impl BufRead,
    out: &mut impl std::io::Write,
) -> Result<bool> {
    write!(out, "{question} [y/N] ")?;
    out.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

/// Prints the report, as text or as JSON, and installs a newer release this copy can install,
/// unless `check`. Fails when the check failed or an install was refused or failed; nothing to
/// install is not a failure.
pub async fn run(home: &Path, check: bool, yes: bool, json: bool) -> Result<()> {
    let https = Https::new().map_err(anyhow::Error::msg)?;
    let exe = wsf_update::running_exe().context("cannot find the running wsf")?;
    let (https, report) = tokio::task::spawn_blocking(move || {
        let report = wsf_update::report(&https, &exe, wsf_update::PUBLIC_KEY);
        (https, report)
    })
    .await?;
    if !json {
        print!("{}", text(&report));
    }
    let installed = match (&report.latest, report.installable().filter(|_| !check)) {
        (Latest::Failed { why }, _) => Err(anyhow!("could not read the latest release: {why}")),
        (_, Some((feed, kind))) => install(home, https, feed.clone(), kind, yes, json)
            .await
            .map(Some),
        _ => Ok(None),
    };
    if json {
        let mut value = serde_json::to_value(&report)?;
        value["installed"] = serde_json::json!(installed.as_ref().ok().and_then(Option::as_deref));
        println!("{}", serde_json::to_string_pretty(&value)?);
    } else if let Ok(Some(text)) = &installed {
        println!("{text}");
    }
    installed.map(drop)
}

/// Installs release `feed` over this copy of `kind`, after consent, with the app closed and the
/// background service stopped; returns what happened, for people.
async fn install(
    home: &Path,
    https: Https,
    feed: Feed,
    kind: Kind,
    yes: bool,
    json: bool,
) -> Result<String> {
    let version = feed.version.clone();
    let Some(app_lock) = wsf_core::lock_app(home)? else {
        bail!(
            "The app is open: install from its Settings page, or quit it first. Nothing was \
             installed."
        );
    };
    match consent(yes, json, std::io::stdin().is_terminal()) {
        Consent::Given => {}
        Consent::Refused => bail!("nothing was installed; pass --yes to install"),
        Consent::Ask => {
            let question = format!(
                "Install Workstation Fabric {version} now? This stops the background service."
            );
            if !confirmed(
                &question,
                &mut std::io::stdin().lock(),
                &mut std::io::stderr(),
            )? {
                return Ok("Nothing was installed.".into());
            }
        }
    }
    let failed = |why: String| anyhow!("could not install Workstation Fabric {version}: {why}");
    let this = Installed::this(kind, home).context("cannot find the running wsf")?;
    let ready = tokio::task::spawn_blocking(move || {
        install::prepare(&https, &feed, &this, wsf_update::PUBLIC_KEY)
    })
    .await?
    .map_err(failed)?;
    // Both locks are held until the files are replaced: no app and no service starts meanwhile.
    let stopped = stop_service(home).await.context("nothing was replaced");
    let (home_lock, was_running) = stopped?;
    let done = tokio::task::spawn_blocking(move || install::apply(ready, false, &[])).await?;
    drop(home_lock);
    drop(app_lock);
    let mut text = done.map_err(failed)?.text;
    if was_running {
        text.push_str(
            "\nThe background service stays stopped: open the app, or run `wsf restart`, to \
             start the new version.",
        );
    }
    Ok(text)
}
/// Stops the background service of `home`, if one runs, and returns the home lock, which keeps
/// another from starting, and whether a service was running.
pub async fn stop_service(home: &Path) -> Result<(File, bool)> {
    match wsf_core::lock_home(home) {
        Ok(lock) => return Ok((lock, false)),
        Err(wsf_core::Error::AlreadyRunning(_)) => {}
        Err(e) => return Err(e.into()),
    }
    // Whatever the channel answers, the lock decides.
    if let Ok(stream) = wsf_platform::ipc::connect(home).await
        && let Ok(mut client) = wsf_core::control::Client::connect(stream).await
    {
        let _ = client.shutdown().await;
    }
    let deadline = Instant::now() + STOP_TIMEOUT;
    loop {
        match wsf_core::lock_home(home) {
            Ok(lock) => return Ok((lock, true)),
            Err(wsf_core::Error::AlreadyRunning(_)) if Instant::now() < deadline => {
                sleep(RETRY).await;
            }
            Err(wsf_core::Error::AlreadyRunning(_)) => bail!(
                "the background service did not stop within 10 s (is `wsf run` running in a \
                 terminal?)"
            ),
            Err(e) => return Err(e.into()),
        }
    }
}

/// The report for people.
fn text(r: &Report) -> String {
    let mut out = String::new();
    let _ = match r.kind {
        Some(kind) => writeln!(
            out,
            "Installed: Workstation Fabric {} ({})",
            r.installed,
            kind.title()
        ),
        None => writeln!(out, "Installed: Workstation Fabric {}", r.installed),
    };
    let _ = match &r.latest {
        Latest::NoInformation => writeln!(
            out,
            "No update information yet: the latest release does not publish it."
        ),
        Latest::UpToDate { .. } => writeln!(out, "Up to date: this is the latest release."),
        Latest::NothingNewer { version } => writeln!(
            out,
            "The latest release, {version}, is not newer: nothing to update."
        ),
        Latest::Newer(feed) => {
            let day = feed
                .day
                .as_ref()
                .map(|d| format!(", published {d}"))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "Workstation Fabric {} is available{day}.",
                feed.version
            );
            feed.notes
                .lines()
                .try_for_each(|line| writeln!(out, "  {line}"))
        }
        // `run` says why, once, on standard error.
        Latest::Failed { .. } => Ok(()),
    };
    let _ = match &r.asset {
        Some(Asset::Download { name }) => {
            writeln!(out, "The release file that replaces this copy: {name}")
        }
        Some(Asset::Notice {
            manager,
            name,
            url,
            command,
        }) => writeln!(
            out,
            "{manager} manages this copy: download {name} from\n  {url}\nand install it with `{command}`."
        ),
        None => Ok(()),
    };
    if let Some(why) = &r.unavailable {
        let _ = writeln!(out, "Cannot update: {why}.");
    }
    out
}

#[cfg(test)]
mod tests {
    use wsf_update::{Feed, Kind};

    use super::*;

    fn newer(notes: &str) -> Latest {
        Latest::Newer(Feed {
            version: "0.2.0".into(),
            day: Some("2026-12-20".into()),
            notes: notes.into(),
            signatures: Default::default(),
        })
    }

    #[test]
    fn the_report_says_what_is_installed_what_is_newer_and_what_to_do() {
        let deb = Report {
            installed: "0.1.0",
            kind: Some(Kind::Deb),
            latest: newer("Faster pairing.\nFewer prompts."),
            asset: Some(Asset::Notice {
                manager: "apt",
                name: "workstation-fabric_0.2.0_amd64.deb".into(),
                url: "https://github.com/gabaeba/workstation-fabric/releases/download/v0.2.0/workstation-fabric_0.2.0_amd64.deb".into(),
                command: "sudo apt install ./workstation-fabric_0.2.0_amd64.deb".into(),
            }),
            unavailable: None,
        };
        assert_eq!(
            text(&deb),
            "Installed: Workstation Fabric 0.1.0 (Debian package)\n\
             Workstation Fabric 0.2.0 is available, published 2026-12-20.\n  \
             Faster pairing.\n  \
             Fewer prompts.\n\
             apt manages this copy: download workstation-fabric_0.2.0_amd64.deb from\n  \
             https://github.com/gabaeba/workstation-fabric/releases/download/v0.2.0/workstation-fabric_0.2.0_amd64.deb\n\
             and install it with `sudo apt install ./workstation-fabric_0.2.0_amd64.deb`.\n"
        );

        let setup = Report {
            kind: Some(Kind::Nsis),
            latest: newer(""),
            asset: Some(Asset::Download {
                name: "workstation-fabric_0.2.0_x64-setup.exe".into(),
            }),
            unavailable: Some(wsf_update::NO_KEY.into()),
            ..deb.clone()
        };
        assert_eq!(
            text(&setup),
            "Installed: Workstation Fabric 0.1.0 (Windows setup)\n\
             Workstation Fabric 0.2.0 is available, published 2026-12-20.\n\
             The release file that replaces this copy: workstation-fabric_0.2.0_x64-setup.exe\n\
             Cannot update: no signing key is built into this copy.\n"
        );

        let none = Report {
            kind: None,
            latest: Latest::NoInformation,
            asset: None,
            unavailable: Some(wsf_update::NOT_FROM_A_RELEASE.into()),
            ..deb
        };
        assert_eq!(
            text(&none),
            "Installed: Workstation Fabric 0.1.0\n\
             No update information yet: the latest release does not publish it.\n\
             Cannot update: not installed from a release; updates are unavailable.\n"
        );
    }

    /// Only `--yes` or a yes typed on a terminal installs; `--json` and a run without a
    /// terminal never ask.
    #[test]
    fn only_a_clear_yes_installs() {
        for (yes, json, terminal, want) in [
            (true, false, false, Consent::Given),
            (true, true, true, Consent::Given),
            (false, false, true, Consent::Ask),
            (false, true, true, Consent::Refused),
            (false, false, false, Consent::Refused),
            (false, true, false, Consent::Refused),
        ] {
            assert_eq!(
                consent(yes, json, terminal),
                want,
                "{yes} {json} {terminal}"
            );
        }
        for (answer, want) in [
            ("y\n", true),
            ("YES\r\n", true),
            (" yes \n", true),
            ("\n", false),
            ("n\n", false),
            ("yep\n", false),
            ("", false),
        ] {
            let mut out = Vec::new();
            let got = confirmed("Install?", &mut answer.as_bytes(), &mut out).unwrap();
            assert_eq!(got, want, "{answer:?}");
            assert_eq!(out, b"Install? [y/N] ");
        }
    }
}
