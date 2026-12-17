//! Bookkeeping for encoders that answer a refresh from a long-term reference,
//! as VideoToolbox does.

use std::collections::VecDeque;

use super::receive::REFERENCES;
use super::send::{EncodeRequest, Refresh};

/// Which of an encoder's long-term references the viewer has.
///
/// The encoder marks some frames with a token. It gets the token back once
/// the viewer has the frame, and predicts a refresh from such a frame only.
#[derive(Debug)]
pub struct LongTerm<T> {
    /// Marked frames that the viewer may not have, oldest first.
    waiting: VecDeque<(u32, T)>,
    /// The newest frame whose token was handed back.
    confirmed: Option<u32>,
    /// The frame encoded last.
    last: Option<u32>,
}

impl<T> Default for LongTerm<T> {
    fn default() -> LongTerm<T> {
        LongTerm {
            waiting: VecDeque::new(),
            confirmed: None,
            last: None,
        }
    }
}

impl<T> LongTerm<T> {
    /// Before a frame is encoded: the tokens to hand back with it and what it
    /// must predict from. [`Refresh::From`] names a long-term reference here.
    pub fn prepare(&mut self, request: &EncodeRequest) -> (Vec<T>, Refresh) {
        let mut tokens = Vec::new();
        // Every frame predicts from the one before it, so who has `acked` has
        // these as well.
        while let Some((frame, token)) = self
            .waiting
            .pop_front_if(|(frame, _)| Some(*frame) <= request.acked)
        {
            self.confirmed = Some(frame);
            tokens.push(token);
        }
        let refresh = match (request.refresh, self.confirmed) {
            (Refresh::From(_), Some(frame)) => Refresh::From(frame),
            (Refresh::From(_), None) => Refresh::Keyframe,
            (other, _) => other,
        };
        (tokens, refresh)
    }

    /// After it was encoded: what it predicts from. `refresh` is what
    /// [`prepare`](LongTerm::prepare) returned, `keyframe` and `token` what
    /// the encoder made of it.
    pub fn encoded(
        &mut self,
        frame: u32,
        refresh: Refresh,
        keyframe: bool,
        token: Option<T>,
    ) -> Option<u32> {
        if keyframe {
            self.confirmed = None;
        }
        if keyframe || refresh != Refresh::None {
            // The frames since the last confirmed one may never have arrived,
            // and later ones no longer prove that they did.
            self.waiting.clear();
        }
        if self.waiting.len() == REFERENCES {
            self.waiting.pop_front();
        }
        self.waiting.extend(token.map(|token| (frame, token)));
        let previous = self.last.replace(frame);
        match refresh {
            _ if keyframe => None,
            Refresh::From(long_term) => Some(long_term),
            _ => previous,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodes `frame`, with its number as the token if it is `marked`.
    /// Returns the tokens handed back and the reference.
    fn encode(
        long_term: &mut LongTerm<u32>,
        frame: u32,
        acked: impl Into<Option<u32>>,
        refresh: Refresh,
        marked: bool,
    ) -> (Vec<u32>, Option<u32>) {
        let request = EncodeRequest {
            frame,
            bitrate_kbps: 1_000,
            refresh,
            acked: acked.into(),
        };
        let (tokens, refresh) = long_term.prepare(&request);
        let keyframe = frame == 0 || refresh == Refresh::Keyframe;
        let token = marked.then_some(frame);
        (tokens, long_term.encoded(frame, refresh, keyframe, token))
    }

    #[test]
    fn a_refresh_predicts_from_the_newest_confirmed_frame() {
        let mut l = LongTerm::default();
        assert_eq!(encode(&mut l, 0, None, Refresh::None, true), (vec![], None));
        assert_eq!(encode(&mut l, 1, None, Refresh::None, true).1, Some(0));
        assert_eq!(encode(&mut l, 2, None, Refresh::None, true).1, Some(1));
        // 1 arrived, and so did what it needed. 2 is lost.
        let answer = encode(&mut l, 3, 1, Refresh::From(1), true);
        assert_eq!(answer, (vec![0, 1], Some(1)));
        // 3 and 4 arrived. That says nothing about 2.
        assert_eq!(encode(&mut l, 4, 1, Refresh::None, false).1, Some(3));
        let answer = encode(&mut l, 5, 4, Refresh::From(4), false);
        assert_eq!(answer, (vec![3], Some(3)));
    }

    #[test]
    fn a_keyframe_ends_all_references() {
        let mut l = LongTerm::default();
        encode(&mut l, 0, None, Refresh::None, true);
        encode(&mut l, 1, 0, Refresh::None, true);
        // The viewer asks for a keyframe, which is lost as well.
        assert_eq!(encode(&mut l, 2, 1, Refresh::Keyframe, false).1, None);
        assert_eq!(encode(&mut l, 3, 1, Refresh::From(1), true).1, None);
        assert_eq!(encode(&mut l, 4, 3, Refresh::From(3), false).1, Some(3));
    }
}
