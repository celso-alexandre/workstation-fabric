//! Tells the user of this device about images and files on their way to its clipboard, and
//! about copies made here that did not get to a peer.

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

/// What to say about a copy now, if anything. `peer` names a device.
fn notice(clip: &ClipInfo, language: Language, peer: impl Fn(usize) -> String) -> Option<Notice> {
    let portuguese = language == Language::Portuguese;
    let say = |english: &str, other: &str| if portuguese { other } else { english }.to_string();
    let what = match clip.kind {
        ClipKind::Text | ClipKind::FormattedText => return None,
        ClipKind::Image => say("image", "imagem"),
        ClipKind::Files if clip.count == 1 => say("1 file", "1 arquivo"),
        ClipKind::Files => format!("{} {}", clip.count, say("files", "arquivos")),
    };
    let what = format!("{what}, {}", describe_size(clip.size));
    let failed = |at: usize, why: String| {
        let (from, to) = (say("from", "de"), say("to", "para"));
        let way = if clip.from.is_some() { from } else { to };
        Notice {
            title: say("Copy failed", "A cópia falhou"),
            body: format!("{what}, {way} {}: {why}", peer(at)),
            running: false,
        }
    };
    if clip.from.is_none() {
        if let Some(why) = clip.problem {
            return Some(Notice {
                title: say("Copy not shared", "Cópia não compartilhada"),
                body: format!("{what}: {why}"),
                running: false,
            });
        }
        return clip
            .peers
            .iter()
            .enumerate()
            .find_map(|(at, p)| match p.state {
                ClipState::Failed(why) => Some(failed(at, why.to_string())),
                _ => None,
            });
    }
    let arriving = clip.peers.first()?;
    match arriving.state {
        ClipState::Receiving => {
            let percent = (arriving.done.min(clip.size) * 100)
                .checked_div(clip.size)
                .unwrap_or(0);
            let title = say("Receiving a copy", "Recebendo cópia");
            Some(Notice {
                title: format!("{title}: {percent}%"),
                body: format!("{what}, {} {}", say("from", "de"), peer(0)),
                running: true,
            })
        }
        ClipState::Pasted => Some(Notice {
            title: say("Ready to paste", "Pronto para colar"),
            body: format!("{what}, {} {}", say("from", "de"), peer(0)),
            running: false,
        }),
        ClipState::Failed(why) => Some(failed(0, why.to_string())),
        _ => None,
    }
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
            let Some(now) = notice(clip, language, name) else {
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

    fn clip(kind: ClipKind, incoming: bool, state: ClipState, done: u64) -> ClipInfo {
        let peer = DeviceId([7; 32]);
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
            peers: vec![ClipPeer { peer, state, done }],
            problem: None,
            can_copy: true,
            thumbnail: false,
        }
    }

    fn said(clip: &ClipInfo, language: Language) -> Option<(String, String, bool)> {
        notice(clip, language, |_| "store".into()).map(|n| (n.title, n.body, n.running))
    }

    #[test]
    fn an_arriving_file_counts_up_until_it_can_be_pasted() {
        let half = clip(ClipKind::Files, true, ClipState::Receiving, 1_000_000);
        let (title, body, running) = said(&half, Language::Portuguese).unwrap();
        assert_eq!((title.as_str(), running), ("Recebendo cópia: 50%", true));
        assert_eq!(body, "1 arquivo, 2.0 MB, de store");
        let done = clip(ClipKind::Files, true, ClipState::Pasted, 2_000_000);
        let (title, _, running) = said(&done, Language::English).unwrap();
        assert_eq!((title.as_str(), running), ("Ready to paste", false));
    }

    #[test]
    fn the_sender_hears_only_of_failures() {
        for state in [ClipState::Sending, ClipState::Pasted, ClipState::Kept] {
            let sent = clip(ClipKind::Files, false, state, 0);
            assert_eq!(said(&sent, Language::English), None);
        }
        let refused = ClipState::Failed(ClipProblem::FilesNotAllowed);
        let sent = clip(ClipKind::Files, false, refused, 0);
        let (title, body, _) = said(&sent, Language::English).unwrap();
        assert_eq!(title, "Copy failed");
        assert!(body.contains("to store: the receiver does not allow files"));
    }

    #[test]
    fn text_is_silent_and_nothing_names_the_content() {
        let text = clip(ClipKind::Text, true, ClipState::Pasted, 0);
        assert_eq!(said(&text, Language::English), None);
        for state in [ClipState::Receiving, ClipState::Pasted] {
            let file = clip(ClipKind::Files, true, state, 0);
            assert!(!format!("{:?}", said(&file, Language::English)).contains("secret"));
        }
    }

    #[test]
    fn the_language_follows_the_locale() {
        assert_eq!(Language::of("pt_BR.UTF-8"), Language::Portuguese);
        assert_eq!(Language::of("en_US.UTF-8"), Language::English);
        assert_eq!(Language::of(""), Language::English);
    }
}
