//! The release files, checked with the updater's own code before the release workflow publishes
//! them (docs/RELEASING.md, the verify job). Opt-in: it reads the folder `WSF_RELEASE_DIR` names,
//! with the assets, their `.minisig` files and `latest.json`.
//!
//! ```sh
//! WSF_RELEASE_DIR=/path/to/release cargo test -p wsf-update --locked --test release_assets -- --ignored
//! ```
//!
//! It uses the public key built into the updater, never one from the environment, so a release
//! signed with another key, or a build whose `PUBLIC_KEY` is still empty, fails it and does not
//! publish.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use wsf_update::{Asset, Kind};

#[test]
#[ignore = "reads the release files in WSF_RELEASE_DIR; the release workflow's verify job runs it"]
fn every_release_file_passes_the_updaters_checks() {
    let dir = PathBuf::from(
        std::env::var_os("WSF_RELEASE_DIR")
            .filter(|dir| !dir.is_empty())
            .expect("Set WSF_RELEASE_DIR to the folder with the release files, their .minisig files and latest.json."),
    );
    let feed = fs::read(dir.join("latest.json"))
        .unwrap_or_else(|e| panic!("{}: {e}", dir.join("latest.json").display()));
    let feed = wsf_update::feed(&feed).unwrap();
    assert_eq!(
        feed.version,
        wsf_update::INSTALLED,
        "latest.json names another version"
    );

    let names: BTreeSet<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    // Exactly the release's files, as the release job requires them: a release missing a file no
    // copy updates from (the .dmg) stops here too.
    xtask::check_assets(&names.iter().cloned().collect::<Vec<_>>(), &feed.version)
        .unwrap_or_else(|e| panic!("{e}"));
    let assets: BTreeSet<&String> = names
        .iter()
        .filter(|name| !name.ends_with(".minisig") && *name != "latest.json")
        .collect();
    assert!(
        !assets.is_empty(),
        "{} holds no release file",
        dir.display()
    );
    // The feed signs exactly the files in the folder.
    assert_eq!(
        feed.signatures.keys().collect::<BTreeSet<_>>(),
        assets,
        "latest.json's signatures and the release files differ"
    );
    for asset in &assets {
        let signature = fs::read_to_string(dir.join(format!("{asset}.minisig")))
            .unwrap_or_else(|e| panic!("{asset}.minisig: {e}"));
        assert_eq!(
            feed.signatures.get(*asset),
            Some(&signature),
            "latest.json carries another signature for {asset}"
        );
        let bytes = fs::read(dir.join(asset)).unwrap();
        wsf_update::verify(&feed, asset, &bytes, wsf_update::PUBLIC_KEY)
            .unwrap_or_else(|e| panic!("{asset}: {e}"));
    }

    // Every file the updater would ask for is in the release: the release tool's names and the
    // updater's cannot drift apart.
    let targets = [
        "x86_64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
    ];
    for kind in Kind::ALL {
        for target in targets {
            let name = match wsf_update::asset(kind, target, &feed.version) {
                Ok(Asset::Download { name } | Asset::Notice { name, .. }) => name,
                Err(_) => continue,
            };
            assert!(
                assets.contains(&name),
                "{kind:?} on {target} updates from {name}, which the release lacks"
            );
        }
    }
}
