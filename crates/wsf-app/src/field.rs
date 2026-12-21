//! The text of the one-line field of the Contexts page (a context's name, a
//! launch's arguments): at most `limit` characters, the caret always at the
//! end, no selection.
//! Input methods address the text in UTF-16 offsets and compose into a marked
//! range; the conversions and the replacing are adapted from GPUI's
//! `examples/input.rs` (gpui 0.3.0, Apache-2.0, Copyright 2022 - 2025 Zed
//! Industries, Inc.; see THIRD_PARTY_NOTICES.md). No GPUI types here: `ui.rs`
//! connects it to GPUI's input handler.

use std::ops::Range;

use wsf_core::context::MAX_CONTEXT_NAME;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameText {
    pub text: String,
    /// What an input method is composing, in bytes of `text`.
    pub marked: Option<Range<usize>>,
    /// The most characters committed text keeps.
    limit: usize,
}

impl NameText {
    /// A context's name: at most [`MAX_CONTEXT_NAME`] characters.
    pub fn new(text: &str) -> NameText {
        NameText::with_limit(text, MAX_CONTEXT_NAME)
    }

    pub fn with_limit(text: &str, limit: usize) -> NameText {
        let mut field = NameText {
            text: String::new(),
            marked: None,
            limit,
        };
        field.replace(None, text, false);
        field
    }

    fn to_utf8(&self, utf16: usize) -> usize {
        let (mut utf8, mut count) = (0, 0);
        for c in self.text.chars() {
            if count >= utf16 {
                break;
            }
            count += c.len_utf16();
            utf8 += c.len_utf8();
        }
        utf8
    }

    fn to_utf16(&self, utf8: usize) -> usize {
        let before = self.text.get(..utf8).unwrap_or(&self.text);
        before.encode_utf16().count()
    }

    fn range_to_utf8(&self, range: &Range<usize>) -> Range<usize> {
        let start = self.to_utf8(range.start);
        start..self.to_utf8(range.end).max(start)
    }

    pub fn len_utf16(&self) -> usize {
        self.text.encode_utf16().count()
    }

    pub fn marked_utf16(&self) -> Option<Range<usize>> {
        let m = self.marked.as_ref()?;
        Some(self.to_utf16(m.start)..self.to_utf16(m.end))
    }

    /// The text of a UTF-16 range, and the range it covers.
    pub fn text_for(&self, range: Range<usize>) -> (String, Range<usize>) {
        let range = self.range_to_utf8(&range);
        let actual = self.to_utf16(range.start)..self.to_utf16(range.end);
        (self.text[range].to_string(), actual)
    }

    /// Replaces the UTF-16 `range`, else the text being composed, else
    /// nothing at the end, with `new` without control characters. `mark`:
    /// `new` is being composed. Committed text is cut to the limit.
    pub fn replace(&mut self, range: Option<Range<usize>>, new: &str, mark: bool) {
        let range = range
            .map(|r| self.range_to_utf8(&r))
            .or(self.marked.clone())
            .unwrap_or(self.text.len()..self.text.len());
        let new: String = new.chars().filter(|c| !c.is_control()).collect();
        self.text.replace_range(range.clone(), &new);
        self.marked = (mark && !new.is_empty()).then(|| range.start..range.start + new.len());
        if !mark && let Some((cut, _)) = self.text.char_indices().nth(self.limit) {
            self.text.truncate(cut);
        }
    }

    /// Removes the last character.
    pub fn backspace(&mut self) {
        self.marked = None;
        self.text.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UTF-16 offsets from an input method land on the right characters,
    /// also after characters outside the basic plane.
    #[test]
    fn input_methods_compose_and_commit_in_utf16_offsets() {
        let mut f = NameText::new("Café 🎮");
        assert_eq!(f.len_utf16(), 7);
        assert_eq!(f.text_for(5..7), ("🎮".to_string(), 5..7));
        // A dead key or an IME composes at the end, then commits.
        f.replace(None, "´", true);
        assert_eq!(f.text, "Café 🎮´");
        assert_eq!(f.marked_utf16(), Some(7..8));
        f.replace(None, "é", false);
        assert_eq!((f.text.as_str(), f.marked.clone()), ("Café 🎮é", None));
        // An explicit range replaces what it covers.
        f.replace(Some(0..4), "Work", false);
        assert_eq!(f.text, "Work 🎮é");
        f.backspace();
        f.backspace();
        assert_eq!(f.text, "Work ");
    }

    /// Committed text stops at 40 characters; a pasted line break goes.
    #[test]
    fn the_name_stops_at_the_limit_and_drops_control_characters() {
        let mut f = NameText::new(&"a".repeat(39));
        f.replace(None, "bc\nd", false);
        assert_eq!(f.text.chars().count(), MAX_CONTEXT_NAME);
        assert!(f.text.ends_with('b'));
        assert_eq!(NameText::new("Calls\r\n").text, "Calls");
        // Another limit, for a launch's arguments.
        let args = NameText::with_limit(&"a".repeat(100), 64);
        assert_eq!(args.text.chars().count(), 64);
    }
}
