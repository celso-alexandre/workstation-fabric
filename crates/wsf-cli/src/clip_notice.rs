//! Tells the user how far an image or files copied on this device are on their way to the
//! clipboards of its peers. The device that receives them says nothing: the user is at the one
//! where the copy was made.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use tokio::sync::broadcast;
use wsf_core::clip::{ClipInfo, ClipKind, ClipState};
use wsf_core::{Node, NodeEvent};

use crate::commands::{describe_size, peer_name};

const DONE_FOR: i32 = 4_000;
const RUNNING_FOR: i32 = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Language {
    English,
    Portuguese,
}

impl Language {
    fn of(locale: &str) -> Language {
        if locale.to_ascii_lowercase().starts_with("pt") {
            Language::Portuguese
        } else {
            Language::English
        }
    }

    fn of_session() -> Language {
        let set = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(set);
        Language::of(&locale.unwrap_or_default())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Notice {
    title: String,
    body: String,
    running: bool,
}

/// What to say about a copy now, if anything. `peer` names the device at a place in its list,
/// and `counts` tells whether a notification can count up.
fn notice(
    clip: &ClipInfo,
    language: Language,
    counts: bool,
    peer: impl Fn(usize) -> String,
) -> Option<Notice> {
    if clip.from.is_some() {
        return None;
    }
    let portuguese = language == Language::Portuguese;
    let say = |english: &str, other: &str| if portuguese { other } else { english }.to_string();
    let what = match clip.kind {
        ClipKind::Text | ClipKind::FormattedText => return None,
        ClipKind::Image => say("image", "imagem"),
        ClipKind::Files if clip.count == 1 => say("1 file", "1 arquivo"),
        ClipKind::Files => format!("{} {}", clip.count, say("files", "arquivos")),
    };
    let what = format!("{what}, {}", describe_size(clip.size));
    if let Some(why) = clip.problem {
        return Some(Notice {
            title: say("Copy not shared", "Cópia não compartilhada"),
            body: format!("{what}: {why}"),
            running: false,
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
        let sending = say("Sending the copy", "Enviando a cópia");
        return Some(Notice {
            title: if counts {
                format!("{sending}: {percent}%")
            } else {
                sending
            },
            body: format!(
                "{what}, {} {}",
                say("to", "para"),
                names(&ClipState::is_running)
            ),
            running: true,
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
            title: say("The copy failed", "A cópia falhou"),
            body: format!("{what}, {} {}: {why}", say("to", "para"), peer(at)),
            running: false,
        });
    }
    let there = names(&|state| state == ClipState::Pasted);
    (!there.is_empty()).then(|| Notice {
        title: format!(
            "{} {there}",
            say("Ready to paste on", "Pronto para colar em")
        ),
        body: what,
        running: false,
    })
}

pub async fn show(node: Arc<Node>, mut events: broadcast::Receiver<NodeEvent>) {
    let language = Language::of_session();
    let mut shown: HashMap<u32, (u32, Notice)> = HashMap::new();
    let mut finished: HashSet<u32> = HashSet::new();
    loop {
        match events.recv().await {
            Ok(NodeEvent::Clip { .. } | NodeEvent::TransferProgress) => {}
            Err(broadcast::error::RecvError::Closed) => return,
            _ => continue,
        }
        let clips = node.clips();
        shown.retain(|id, _| clips.iter().any(|c| c.id == *id));
        finished.retain(|id| clips.iter().any(|c| c.id == *id));
        for clip in &clips {
            if finished.contains(&clip.id) {
                continue;
            }
            let name = |at: usize| {
                clip.peers
                    .get(at)
                    .map_or(String::new(), |p| peer_name(&node, p.peer))
            };
            let Some(now) = notice(clip, language, wsf_platform::NOTICES_CHANGE, name) else {
                continue;
            };
            let before = shown.get(&clip.id);
            if before.is_some_and(|(_, last)| *last == now) {
                continue;
            }
            let replaces = before.map_or(0, |(id, _)| *id);
            let (title, body) = (now.title.clone(), now.body.clone());
            let time = if now.running { RUNNING_FOR } else { DONE_FOR };
            let sent = tokio::task::spawn_blocking(move || {
                wsf_platform::notify(replaces, &title, &body, time)
            });
            match sent.await {
                Ok(Ok(id)) => {
                    if !now.running {
                        finished.insert(clip.id);
                    }
                    shown.insert(clip.id, (id, now));
                }
                Ok(Err(e)) => {
                    tracing::debug!("cannot show a notification: {e}");
                    finished.insert(clip.id);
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
        notice(clip, language, true, name).map(|n| (n.title, n.body, n.running))
    }

    #[test]
    fn a_copied_file_counts_up_until_it_can_be_pasted_there() {
        let half = clip(ClipKind::Files, false, &[(ClipState::Sending, 1_000_000)]);
        let (title, body, running) = said(&half, Language::Portuguese).unwrap();
        assert_eq!((title.as_str(), running), ("Enviando a cópia: 50%", true));
        assert_eq!(body, "1 arquivo, 2.0 MB, para store");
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
        let said = |done| notice(&at(done), Language::English, false, |_| "store".into());
        assert_eq!(said(0).unwrap().title, "Sending the copy");
        assert_eq!(said(0), said(1_500_000));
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

    #[test]
    fn the_language_follows_the_locale() {
        assert_eq!(Language::of("pt_BR.UTF-8"), Language::Portuguese);
        assert_eq!(Language::of("en_US.UTF-8"), Language::English);
        assert_eq!(Language::of(""), Language::English);
    }
}
