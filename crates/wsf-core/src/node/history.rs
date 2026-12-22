//! The clipboard history (D77): what was copied here or came from a peer, and
//! where each copy is on its way. Kept in memory only, never on disk, except
//! the received files a clip points at, which go with it.
//!
//! Rules: only [`ClipInfo`] leaves this module, and only to clients. Dropping
//! a [`Content`] may delete files, so callers drop what [`History`] gives back
//! after they released the state lock.

use std::hash::{DefaultHasher, Hash, Hasher};

use tokio::sync::watch;

use super::files::Stop;
use super::*;
use crate::clip::{
    Clip, ClipInfo, ClipKind, ClipPeer, ClipProblem, ClipState, MAX_NAMES, decode_png, preview,
    thumbnail,
};
use crate::files::MAX_LEAF;

/// Entries kept.
const MAX_ENTRIES: usize = 50;
/// Contents kept for "Copy": bytes in memory, and bytes of received files.
/// The newest content is kept whatever its size.
const MAX_MEMORY: u64 = 96 * 1024 * 1024;
const MAX_DISK: u64 = 1_000_000_000;

/// A folder with received files, deleted when it drops.
pub(super) struct Folder(pub(super) PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            debug!("cannot delete the received files of a clip yet: {e}");
        }
    }
}

/// The content of a clip. The history, a send that runs and the clipboard
/// this node wrote hold it; the last of them deletes its received files.
pub(super) struct Content {
    pub(super) clip: Clip,
    pub(super) about: About,
    /// The same for the same content, however it is encoded.
    pub(super) hash: u64,
    pub(super) folder: Option<Folder>,
}

/// What a list shows of a clip.
#[derive(Clone)]
pub(super) struct About {
    pub(super) kind: ClipKind,
    pub(super) preview: String,
    pub(super) names: Vec<String>,
    pub(super) count: u32,
    pub(super) size: u64,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) thumbnail: Option<Vec<u8>>,
}

impl About {
    /// What an offer or a plain text says before its content is here.
    pub(super) fn arriving<'a>(
        kind: ClipKind,
        size: u64,
        names: impl IntoIterator<Item = &'a str>,
    ) -> About {
        let names: Vec<&str> = names.into_iter().collect();
        About {
            kind,
            preview: String::new(),
            count: names.len() as u32,
            names: (names.iter().take(MAX_NAMES))
                .map(|name| crate::protocol::clean(name, MAX_LEAF))
                .collect(),
            size,
            width: 0,
            height: 0,
            thumbnail: None,
        }
    }

    /// Describes a clip and gives the hash of its content: of the text and
    /// whether it is formatted, of the pixels, of the files' paths, sizes and
    /// times. `None` for an image that does not decode. Blocking.
    pub(super) fn of(clip: &Clip) -> Option<(About, u64)> {
        let kind = clip.kind();
        let mut hasher = DefaultHasher::new();
        (kind as u8).hash(&mut hasher);
        let paths = || clip.files.iter().filter_map(|f| f.file_name());
        let names: Vec<_> = paths().map(|n| n.to_string_lossy()).collect();
        let mut about = About::arriving(kind, 0, names.iter().map(|n| &**n));
        match kind {
            ClipKind::Files => {
                for path in &clip.files {
                    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file());
                    let size = meta.as_ref().map_or(0, |m| m.len());
                    let time = meta.and_then(|m| m.modified().ok());
                    (path, size, time).hash(&mut hasher);
                    about.size = about.size.saturating_add(size);
                }
            }
            ClipKind::Image => {
                let png = clip.png.as_deref().unwrap_or_default();
                about.size = png.len() as u64;
                if !clip.image_too_large {
                    let pixels = decode_png(png).ok()?;
                    (pixels.width, pixels.height, &pixels.rgba).hash(&mut hasher);
                    (about.width, about.height) = (pixels.width, pixels.height);
                    about.thumbnail = thumbnail(&pixels).ok();
                }
            }
            ClipKind::Text | ClipKind::FormattedText => {
                let text = clip.text.as_deref().unwrap_or_default();
                // Adapters may give back other line ends than they got.
                text.replace("\r\n", "\n").hash(&mut hasher);
                about.preview = preview(text);
                about.size = memory(clip);
            }
        }
        Some((about, hasher.finish()))
    }
}

/// Bytes of a clip in memory.
fn memory(clip: &Clip) -> u64 {
    let parts = [
        clip.text.as_ref().map(String::len),
        clip.html.as_ref().map(String::len),
        clip.rtf.as_ref().map(Vec::len),
        clip.png.as_ref().map(Vec::len),
    ];
    parts.into_iter().flatten().map(|n| n as u64).sum()
}

/// One entry. `content` is gone when it was too much to keep, and before it
/// arrived.
struct Entry {
    id: u32,
    at_ms: u64,
    from: Option<DeviceId>,
    about: About,
    hash: Option<u64>,
    content: Option<Arc<Content>>,
    legs: Vec<Leg>,
    problem: Option<ClipProblem>,
}

/// A clip on its way to or from one peer.
struct Leg {
    number: u64,
    peer: DeviceId,
    state: ClipState,
    done: Arc<AtomicU64>,
    stop: watch::Sender<Option<Stop>>,
}

/// What the task of a leg needs.
pub(super) struct Way {
    pub(super) number: u64,
    pub(super) stop: watch::Receiver<Option<Stop>>,
    pub(super) done: Arc<AtomicU64>,
}

/// Newest last.
#[derive(Default)]
pub(super) struct History {
    list: Vec<Entry>,
    last_id: u32,
    last_leg: u64,
}

impl History {
    /// Adds a copy made here at the top. An entry with the same content is
    /// moved there, keeping its number.
    pub(super) fn copied(
        &mut self,
        about: About,
        hash: u64,
        content: Option<Arc<Content>>,
        problem: Option<ClipProblem>,
    ) {
        let same = self.list.iter().position(|e| e.hash == Some(hash));
        let old = same.map(|at| self.list.remove(at));
        self.last_id += u32::from(old.is_none());
        self.list.push(Entry {
            id: old.map_or(self.last_id, |e| e.id),
            at_ms: crate::unix_ms(),
            from: None,
            about,
            hash: Some(hash),
            content,
            legs: Vec::new(),
            problem,
        });
    }

    /// Moves the entry with received files to the top: they stay the peer's.
    pub(super) fn raise(&mut self, id: u32) {
        if let Some(at) = self.list.iter().position(|e| e.id == id) {
            let mut entry = self.list.remove(at);
            entry.at_ms = crate::unix_ms();
            self.list.push(entry);
        }
    }

    /// Adds a clip that begins to arrive. Its entry's number and its way.
    pub(super) fn arriving(&mut self, peer: DeviceId, about: About) -> (u32, Way) {
        self.last_id += 1;
        self.list.push(Entry {
            id: self.last_id,
            at_ms: crate::unix_ms(),
            from: Some(peer),
            about,
            hash: None,
            content: None,
            legs: Vec::new(),
            problem: None,
        });
        let way = self.leg(peer, ClipState::Receiving);
        (self.last_id, way)
    }

    /// The copy at the top starts on its way to `peer`.
    pub(super) fn send_to(&mut self, peer: DeviceId) -> Way {
        self.leg(peer, ClipState::Sending)
    }

    fn leg(&mut self, peer: DeviceId, state: ClipState) -> Way {
        self.last_leg += 1;
        let (stop, stopped) = watch::channel(None);
        let done = Arc::<AtomicU64>::default();
        let entry = self.list.last_mut().expect("just added");
        entry.legs.push(Leg {
            number: self.last_leg,
            peer,
            state,
            done: done.clone(),
            stop,
        });
        Way {
            number: self.last_leg,
            stop: stopped,
            done,
        }
    }

    /// A clip arrived: its entry gets the content and takes the place of an
    /// older one with the same.
    pub(super) fn arrived(&mut self, number: u64, content: &Arc<Content>) {
        self.list.retain(|e| {
            e.hash != Some(content.hash) || e.legs.iter().any(|leg| leg.number == number)
        });
        let mine = |e: &&mut Entry| e.legs.iter().any(|leg| leg.number == number);
        if let Some(entry) = self.list.iter_mut().find(mine) {
            entry.about = content.about.clone();
            entry.hash = Some(content.hash);
            entry.content = Some(content.clone());
        }
    }

    /// Ends a way. The kind of its clip, its peer and whether it came from
    /// there, or `None` if a newer copy of the same took the entry. A clip that
    /// was replaced while it arrived leaves nothing.
    pub(super) fn ended(
        &mut self,
        number: u64,
        state: ClipState,
    ) -> Option<(ClipKind, DeviceId, bool)> {
        let has = |e: &Entry| e.legs.iter().any(|leg| leg.number == number);
        let at = self.list.iter().position(has)?;
        let entry = &mut self.list[at];
        let incoming = entry.from.is_some();
        let leg = entry.legs.iter_mut().find(|leg| leg.number == number)?;
        leg.state = state;
        let result = (entry.about.kind, leg.peer, incoming);
        if incoming && state == ClipState::Replaced {
            self.list.remove(at);
        }
        Some(result)
    }

    /// Asks the running ways that `which` picks to stop: it gets the peer,
    /// whether the clip comes from there, and its kind.
    pub(super) fn stop(&self, stop: Stop, which: impl Fn(DeviceId, bool, ClipKind) -> bool) {
        for entry in &self.list {
            for leg in entry.legs.iter().filter(|leg| leg.state.is_running()) {
                if which(leg.peer, entry.from.is_some(), entry.about.kind) {
                    leg.stop.send_replace(Some(stop));
                }
            }
        }
    }

    /// Stops the ways of entry `id`. `false`: none runs.
    pub(super) fn cancel(&self, id: u32) -> bool {
        let entry = self.list.iter().find(|e| e.id == id);
        let legs = entry.map(|e| e.legs.as_slice()).unwrap_or_default();
        let running = legs.iter().filter(|leg| leg.state.is_running());
        running.fold(false, |_, leg| {
            leg.stop.send_replace(Some(Stop::Cancelled));
            true
        })
    }

    pub(super) fn any_running(&self) -> bool {
        self.running().next().is_some()
    }

    fn running(&self) -> impl Iterator<Item = (&Entry, &Leg)> {
        let legs = self
            .list
            .iter()
            .flat_map(|e| e.legs.iter().map(move |leg| (e, leg)));
        legs.filter(|(_, leg)| leg.state.is_running())
    }

    /// Bytes of files that still arrive.
    pub(super) fn owed(&self) -> u64 {
        let files = |e: &Entry| e.from.is_some() && e.about.kind == ClipKind::Files;
        self.running()
            .filter(|(entry, _)| files(entry))
            .map(|(e, leg)| (e.about.size).saturating_sub(leg.done.load(Ordering::Relaxed)))
            .fold(0, u64::saturating_add)
    }

    /// The last try to share the content with this hash did not get
    /// everywhere, so copying it again tries again.
    pub(super) fn unfinished(&self, hash: u64) -> bool {
        let entry = self.list.iter().find(|e| e.hash == Some(hash));
        entry.is_some_and(|e| {
            let missed = |leg: &Leg| {
                matches!(
                    leg.state,
                    ClipState::Failed(_) | ClipState::Cancelled { .. } | ClipState::Replaced
                )
            };
            e.problem.is_some() || (e.from.is_none() && e.legs.iter().any(missed))
        })
    }

    pub(super) fn content(&self, id: u32) -> Option<Arc<Content>> {
        self.list.iter().find(|e| e.id == id)?.content.clone()
    }

    pub(super) fn thumbnail(&self, id: u32) -> Option<Vec<u8>> {
        let entry = self.list.iter().find(|e| e.id == id)?;
        entry.about.thumbnail.clone()
    }

    /// Forgets everything that is not on its way. How many entries, and what
    /// they held.
    pub(super) fn clear(&mut self) -> (usize, Vec<Arc<Content>>) {
        let running = |e: &mut Entry| e.legs.iter().any(|leg| leg.state.is_running());
        let gone: Vec<Entry> = self.list.extract_if(.., |e| !running(e)).collect();
        let count = gone.len();
        (count, gone.into_iter().filter_map(|e| e.content).collect())
    }

    /// Keeps to the limits, the oldest going first. What was dropped.
    pub(super) fn trim(&mut self) -> Vec<Arc<Content>> {
        let mut gone = Vec::new();
        let extra = self.list.len().saturating_sub(MAX_ENTRIES);
        gone.extend(self.list.drain(..extra).filter_map(|e| e.content));
        let (mut memory_used, mut disk, mut newest) = (0u64, 0u64, true);
        for entry in self.list.iter_mut().rev() {
            let Some(content) = &entry.content else {
                continue;
            };
            memory_used += memory(&content.clip);
            disk += content.folder.as_ref().map_or(0, |_| content.about.size);
            if !std::mem::take(&mut newest) && (memory_used > MAX_MEMORY || disk > MAX_DISK) {
                gone.extend(entry.content.take());
            }
        }
        gone
    }

    /// The entries for clients, newest first.
    pub(super) fn infos(&self) -> Vec<ClipInfo> {
        let peer = |leg: &Leg| ClipPeer {
            peer: leg.peer,
            state: leg.state,
            done: leg.done.load(Ordering::Relaxed),
        };
        let info = |e: &Entry| ClipInfo {
            id: e.id,
            at_ms: e.at_ms,
            from: e.from,
            kind: e.about.kind,
            preview: e.about.preview.clone(),
            names: e.about.names.clone(),
            count: e.about.count,
            size: e.about.size,
            width: e.about.width,
            height: e.about.height,
            peers: e.legs.iter().map(peer).collect(),
            problem: e.problem,
            can_copy: e.content.is_some(),
            thumbnail: e.about.thumbnail.is_some(),
        };
        self.list.iter().rev().map(info).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy(history: &mut History, clip: Clip) -> u32 {
        let (about, hash) = About::of(&clip).unwrap();
        let content = Content {
            clip,
            about: about.clone(),
            hash,
            folder: None,
        };
        history.copied(about, hash, Some(Arc::new(content)), None);
        history.trim();
        history.infos()[0].id
    }

    #[test]
    fn the_oldest_contents_go_first_and_the_newest_always_stays() {
        let mut history = History::default();
        // 40 MB each, more than any reader gives.
        let big = |c: &str| Clip::text(c.repeat(40_000_000));
        let ids = ["a", "b", "c"].map(|c| copy(&mut history, big(c)));
        let kept = |h: &History| {
            let infos = h.infos().into_iter();
            infos.map(|i| (i.id, i.can_copy)).collect::<Vec<_>>()
        };
        assert_eq!(
            kept(&history),
            [(ids[2], true), (ids[1], true), (ids[0], false)]
        );
        // The same again: its entry moves up, and has its content again.
        assert_eq!(copy(&mut history, big("a")), ids[0]);
        assert_eq!(
            kept(&history),
            [(ids[0], true), (ids[2], true), (ids[1], false)]
        );
        let huge = copy(&mut history, Clip::text("h".repeat(110_000_000)));
        assert_eq!(kept(&history)[..2], [(huge, true), (ids[0], false)]);

        for i in 0..60 {
            copy(&mut history, Clip::text(i.to_string()));
        }
        let previews = history.infos().into_iter().map(|i| i.preview);
        let expected = (10..60).rev().map(|i| i.to_string());
        assert!(previews.eq(expected), "the last 50");
    }
}
