//! `wsf update`: whether a newer release exists and which of its files would replace this
//! copy. It reads GitHub only, and only when run. Installing comes later.

use std::fmt::Write;

use anyhow::{Context, Result, bail};
use wsf_update::{Asset, Https, Latest, Report};

/// Prints the report, as text or as JSON. Fails only when the latest release could not be
/// read.
pub fn run(json: bool) -> Result<()> {
    let https = Https::new().map_err(anyhow::Error::msg)?;
    let exe = wsf_update::running_exe().context("cannot find the running wsf")?;
    let report = wsf_update::report(&https, &exe, wsf_update::PUBLIC_KEY);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", text(&report));
    }
    if let Latest::Failed { why } = &report.latest {
        bail!("could not read the latest release: {why}");
    }
    Ok(())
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
            writeln!(out, "The release file that would replace this copy: {name}")
        }
        Some(Asset::Notice { name, url, command }) => writeln!(
            out,
            "apt manages this copy: download {name} from\n  {url}\nand install it with `{command}`."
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
             The release file that would replace this copy: workstation-fabric_0.2.0_x64-setup.exe\n\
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
}
