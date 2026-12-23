//! Tells the user how far an image or files copied on this device are on their way to the
//! clipboards of its peers, if that takes a while or fails. The device that receives them says
//! nothing: the user is at the one where the copy was made.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::broadcast;
use wsf_core::clip::{ClipInfo, ClipKind, ClipState};
use wsf_core::{Node, NodeEvent};
use wsf_text::{Language, labeled, service, size_text, tr, trn};

use crate::commands::peer_name;

const DONE_FOR: i32 = 4_000;
/// A notification that counts up stays between two steps. One that cannot change goes like the
/// others.
const RUNNING_FOR: i32 = if wsf_platform::NOTICES_CHANGE {
    30_000
} else {
    DONE_FOR
};
/// A copy that is there sooner is not worth a word: nobody waits for it.
const QUICK: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Running,
    Over,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Notice {
    title: String,
    body: String,
    stage: Stage,
}

/// Whether to say `now` after `last` about a copy made `age` ago. The end of one is news only to
/// a user who was told that it is on its way, a failure always.
fn worth_saying(now: &Notice, last: Option<&Notice>, age: Duration) -> bool {
    match now.stage {
        Stage::Running => age >= QUICK && last != Some(now),
        Stage::Over => last.is_some(),
        Stage::Failed => true,
    }
}

/// What to say about a copy now, if anything, in the language that shows. `peer` names the
/// device at a place in its list, and `counts` tells whether a notification can count up.
fn notice(clip: &ClipInfo, counts: bool, peer: impl Fn(usize) -> String) -> Option<Notice> {
    if clip.from.is_some() {
        return None;
    }
    let size = size_text(clip.size);
    let what = match clip.kind {
        ClipKind::Text | ClipKind::FormattedText => return None,
        ClipKind::Image => tr!("image, {size}", size),
        ClipKind::Files => trn!("1 file, {size}", "{n} files, {size}", n = clip.count, size),
    };
    if let Some(why) = clip.problem {
        return Some(Notice {
            title: tr!("Copy not shared").into(),
            body: labeled(&what, &service(&why.to_string())),
            stage: Stage::Failed,
        });
    }
    let names = |of: &dyn Fn(ClipState) -> bool| {
        let peers = clip.peers.iter().enumerate();
        let found: Vec<String> = peers
            .filter(|(_, p)| of(p.state))
            .map(|(at, _)| peer(at))
            .collect();
        found.join(", ")
    };
    if clip.peers.iter().any(|p| p.state.is_running()) {
        let sent = clip.peers.iter().map(|p| match p.state {
            ClipState::Sending => p.done.min(clip.size),
            _ => clip.size,
        });
        let all = u128::from(clip.size) * clip.peers.len() as u128;
        let percent = (sent.map(u128::from).sum::<u128>() * 100)
            .checked_div(all)
            .unwrap_or(0);
        return Some(Notice {
            title: match counts {
                true => tr!("Sending the copy: {percent}%", percent),
                false => tr!("Sending the copy").into(),
            },
            body: tr!(
                "{what}, to {names}",
                what,
                names = names(&ClipState::is_running)
            ),
            stage: Stage::Running,
        });
    }
    let failed = clip
        .peers
        .iter()
        .enumerate()
        .find_map(|(at, p)| match p.state {
            ClipState::Failed(why) => Some((at, why)),
            _ => None,
        });
    if let Some((at, why)) = failed {
        return Some(Notice {
            title: tr!("The copy failed").into(),
            body: labeled(
                &tr!("{what}, to {names}", what, names = peer(at)),
                &service(&why.to_string()),
            ),
            stage: Stage::Failed,
        });
    }
    let on = |state| Some(names(&|s| s == state)).filter(|names| !names.is_empty());
    let ended = |of: &dyn Fn(ClipState) -> bool| clip.peers.iter().any(|p| of(p.state));
    let title = if let Some(names) = on(ClipState::Pasted) {
        tr!("Ready to paste on {names}", names)
    } else if let Some(names) = on(ClipState::Kept) {
        tr!("In the clipboard history of {names}", names)
    } else if ended(&|state| state == ClipState::Replaced) {
        tr!("A newer copy took its place").into()
    } else if ended(&|state| matches!(state, ClipState::Cancelled { .. })) {
        tr!("The copy was cancelled").into()
    } else {
        return None;
    };
    Some(Notice {
        title,
        body: what,
        stage: Stage::Over,
    })
}

/// What the user was told about a copy.
struct Told {
    since: Instant,
    /// The last notification and its number.
    last: Option<(u32, Notice)>,
    /// There is nothing more to say.
    finished: bool,
}

pub async fn show(node: Arc<Node>, mut events: broadcast::Receiver<NodeEvent>, home: PathBuf) {
    let mut told: HashMap<u32, Told> = HashMap::new();
    loop {
        match events.recv().await {
            Ok(NodeEvent::Clip { .. } | NodeEvent::TransferProgress) => {}
            Err(broadcast::error::RecvError::Closed) => return,
            _ => continue,
        }
        let clips = node.clips();
        told.retain(|id, _| clips.iter().any(|c| c.id == *id));
        for clip in &clips {
            let told = told.entry(clip.id).or_insert_with(|| {
                // The one picked in the app, which may have changed since the last copy.
                wsf_text::set(Language::picked(&home));
                Told {
                    since: Instant::now(),
                    last: None,
                    finished: false,
                }
            });
            if told.finished {
                continue;
            }
            let name = |at: usize| {
                clip.peers
                    .get(at)
                    .map_or(String::new(), |p| peer_name(&node, p.peer))
            };
            let Some(now) = notice(clip, wsf_platform::NOTICES_CHANGE, name) else {
                continue;
            };
            told.finished = now.stage != Stage::Running;
            let last = told.last.as_ref();
            if !worth_saying(&now, last.map(|(_, n)| n), told.since.elapsed()) {
                continue;
            }
            let replaces = last.map_or(0, |(id, _)| *id);
            let (title, body) = (now.title.clone(), now.body.clone());
            let time = match now.stage {
                Stage::Running => RUNNING_FOR,
                Stage::Over | Stage::Failed => DONE_FOR,
            };
            let sent = tokio::task::spawn_blocking(move || {
                wsf_platform::notify(replaces, &title, &body, time)
            });
            match sent.await {
                Ok(Ok(id)) => told.last = Some((id, now)),
                Ok(Err(e)) => {
                    tracing::debug!("cannot show a notification: {e}");
                    told.finished = true;
                }
                Err(_) => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsf_core::DeviceId;
    use wsf_core::clip::{ClipPeer, ClipProblem};

    fn clip(kind: ClipKind, incoming: bool, states: &[(ClipState, u64)]) -> ClipInfo {
        let peer = DeviceId([7; 32]);
        let peers = states
            .iter()
            .map(|&(state, done)| ClipPeer { peer, state, done });
        ClipInfo {
            id: 1,
            at_ms: 0,
            from: incoming.then_some(peer),
            kind,
            preview: "secret".into(),
            names: vec!["secret.pdf".into()],
            count: 1,
            size: 2_000_000,
            width: 0,
            height: 0,
            peers: peers.collect(),
            problem: None,
            can_copy: true,
            thumbnail: false,
        }
    }

    fn said(clip: &ClipInfo, language: Language) -> Option<(String, String, bool)> {
        let name = |at: usize| ["store", "living room"][at].to_string();
        wsf_text::set(Some(language));
        let said = notice(clip, true, name).map(|n| (n.title, n.body, n.stage == Stage::Running));
        wsf_text::set(None);
        said
    }

    #[test]
    fn a_copied_file_counts_up_until_it_can_be_pasted_there() {
        let half = clip(ClipKind::Files, false, &[(ClipState::Sending, 1_000_000)]);
        let (title, body, running) = said(&half, Language::Portuguese).unwrap();
        assert_eq!((title.as_str(), running), ("Enviando a cópia: 50%", true));
        assert_eq!(body, "1 arquivo, 2,0 MB, para store");
        let done = clip(ClipKind::Files, false, &[(ClipState::Pasted, 2_000_000)]);
        let (title, _, running) = said(&done, Language::English).unwrap();
        assert_eq!(
            (title.as_str(), running),
            ("Ready to paste on store", false)
        );
    }

    #[test]
    fn a_notice_that_cannot_change_does_not_count() {
        let at = |done| clip(ClipKind::Files, false, &[(ClipState::Sending, done)]);
        let said = |done| notice(&at(done), false, |_| "store".into());
        assert_eq!(said(0).unwrap().title, "Sending the copy");
        assert_eq!(said(0), said(1_500_000));
    }

    #[test]
    fn only_a_copy_that_takes_a_while_or_fails_is_worth_a_word() {
        let of = |state| {
            let clip = clip(ClipKind::Image, false, &[(state, 0)]);
            notice(&clip, true, |_| "store".into()).unwrap()
        };
        let (at_once, later) = (Duration::from_millis(300), Duration::from_secs(5));
        let sending = of(ClipState::Sending);
        let ready = of(ClipState::Pasted);
        let failed = of(ClipState::Failed(ClipProblem::FilesNotAllowed));
        // A screenshot is there before anybody could look for it.
        assert!(!worth_saying(&sending, None, at_once));
        assert!(!worth_saying(&ready, None, at_once));
        assert!(worth_saying(&sending, None, later));
        assert!(!worth_saying(&sending, Some(&sending), later));
        assert!(worth_saying(&ready, Some(&sending), later));
        assert!(worth_saying(&failed, None, at_once));
    }

    #[test]
    fn every_end_takes_the_place_of_the_count() {
        for (state, title) in [
            (ClipState::Kept, "In the clipboard history of store"),
            (ClipState::Replaced, "A newer copy took its place"),
            (
                ClipState::Cancelled { by_peer: true },
                "The copy was cancelled",
            ),
        ] {
            let ended = clip(ClipKind::Files, false, &[(state, 1_000_000)]);
            let (said, _, running) = said(&ended, Language::English).unwrap();
            assert_eq!((said.as_str(), running), (title, false));
        }
    }

    #[test]
    fn two_peers_share_one_notice() {
        let one = [(ClipState::Pasted, 2_000_000), (ClipState::Sending, 0)];
        let (title, body, _) =
            said(&clip(ClipKind::Image, false, &one), Language::English).unwrap();
        assert_eq!(title, "Sending the copy: 50%");
        assert!(body.ends_with("to living room"), "{body}");
        let both = [(ClipState::Pasted, 0), (ClipState::Pasted, 0)];
        let (title, ..) = said(&clip(ClipKind::Image, false, &both), Language::English).unwrap();
        assert_eq!(title, "Ready to paste on store, living room");
    }

    #[test]
    fn a_failure_says_why() {
        let refused = ClipState::Failed(ClipProblem::FilesNotAllowed);
        let sent = clip(ClipKind::Files, false, &[(refused, 0)]);
        let (title, body, _) = said(&sent, Language::English).unwrap();
        assert_eq!(title, "The copy failed");
        assert!(body.ends_with("to store: the receiver does not allow files"));
    }

    #[test]
    fn the_receiver_and_text_are_silent_and_nothing_names_the_content() {
        for state in [ClipState::Receiving, ClipState::Pasted] {
            let file = clip(ClipKind::Files, true, &[(state, 0)]);
            assert_eq!(said(&file, Language::English), None);
        }
        let text = clip(ClipKind::Text, false, &[(ClipState::Pasted, 0)]);
        assert_eq!(said(&text, Language::English), None);
        let file = clip(ClipKind::Files, false, &[(ClipState::Sending, 0)]);
        assert!(!format!("{:?}", said(&file, Language::English)).contains("secret"));
    }
}
