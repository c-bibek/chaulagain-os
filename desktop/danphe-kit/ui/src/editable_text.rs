// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The text of an editor with its cursor and selection. Positions are
//! UTF-8 byte offsets that always sit on grapheme boundaries, so a cursor
//! never splits an accented letter, an emoji sequence or a Hangul syllable.
//!
//! The text may be a password: every copy the editor lets go of, the undo
//! history's included, is wiped first.

use danphe_base::secret::wipe_string;

use crate::text::icu;

const HISTORY_LIMIT: usize = 100;

// A string that wipes its buffer when it goes.
#[derive(Default, PartialEq)]
struct Text(String);

impl Clone for Text {
    fn clone(&self) -> Text {
        let mut copy = String::with_capacity(self.0.len());
        copy.push_str(&self.0);
        Text(copy)
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        wipe_string(&mut self.0);
    }
}

#[derive(Clone)]
struct State {
    text: Text,
    cursor: usize,
    anchor: usize,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Edit {
    None,
    Typing,
    Other,
}

fn utf16_length(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// The text, its cursor and selection, and the undo history.
#[derive(Clone)]
pub struct EditableText {
    text: Text,
    revision: u64,
    cursor: usize,
    anchor: usize,
    // One flag per byte and one past the end.
    grapheme_starts: Vec<bool>,
    word_boundaries: Vec<bool>,
    history: Vec<State>,
    undo_index: usize,
    last_edit: Edit,
}

impl Default for EditableText {
    fn default() -> Self {
        EditableText::new()
    }
}

impl EditableText {
    pub fn new() -> EditableText {
        let mut text = EditableText {
            text: Text::default(),
            revision: 0,
            cursor: 0,
            anchor: 0,
            grapheme_starts: Vec::new(),
            word_boundaries: Vec::new(),
            history: Vec::new(),
            undo_index: 0,
            last_edit: Edit::None,
        };
        text.update_boundaries();
        text.history.push(State { text: Text::default(), cursor: 0, anchor: 0 });
        text
    }

    pub fn text(&self) -> &str {
        &self.text.0
    }

    /// Counts the changes of the text.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Clears the selection and the undo history.
    pub fn set_text(&mut self, text: &str) {
        self.text = Text(text.to_owned());
        self.revision += 1;
        self.cursor = self.text.0.len();
        self.anchor = self.cursor;
        self.update_boundaries();
        self.history = vec![State { text: self.text.clone(), cursor: self.cursor, anchor: self.anchor }];
        self.undo_index = 0;
        self.last_edit = Edit::None;
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn anchor(&self) -> usize {
        self.anchor
    }

    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    pub fn selection_start(&self) -> usize {
        self.cursor.min(self.anchor)
    }

    pub fn selection_end(&self) -> usize {
        self.cursor.max(self.anchor)
    }

    pub fn selected_text(&self) -> String {
        self.text.0[self.selection_start()..self.selection_end()].to_owned()
    }

    /// Snapped to the grapheme boundary at or before the position.
    pub fn set_cursor(&mut self, position: usize, keep_anchor: bool) {
        self.cursor = self.snapped(position);
        if !keep_anchor {
            self.anchor = self.cursor;
        }
        self.last_edit = Edit::None;
    }

    pub fn select(&mut self, anchor: usize, cursor: usize) {
        self.anchor = self.snapped(anchor);
        self.cursor = self.snapped(cursor);
        self.last_edit = Edit::None;
    }

    pub fn select_all(&mut self) {
        self.select(0, self.text.0.len());
    }

    /// Replaces the selection, which may be empty. Typing in a row undoes
    /// as one. With a maximum length in UTF-16 units, the inserted text is
    /// cut back by graphemes to fit; nothing replacing nothing records
    /// nothing.
    pub fn insert(&mut self, text: &str, typing: bool, maximum_length: usize) {
        let edit = if typing { Edit::Typing } else { Edit::Other };
        self.replace(self.selection_start(), self.selection_end(), text, edit, maximum_length);
    }

    pub fn erase(&mut self, start: usize, end: usize) {
        let (start, end) = (self.snapped(start), self.snapped(end));
        self.replace(start, end, "", Edit::Other, 0);
    }

    /// Deletes the selection, or the grapheme or word before the cursor.
    pub fn delete_backward(&mut self, word: bool) {
        if self.has_selection() {
            self.replace(self.selection_start(), self.selection_end(), "", Edit::Other, 0);
            return;
        }
        let start = if word { self.previous_word_start(self.cursor) } else { self.previous_grapheme(self.cursor) };
        if start != self.cursor {
            self.replace(start, self.cursor, "", Edit::Other, 0);
        }
    }

    /// Deletes the selection, or the grapheme or word after the cursor.
    pub fn delete_forward(&mut self, word: bool) {
        if self.has_selection() {
            self.replace(self.selection_start(), self.selection_end(), "", Edit::Other, 0);
            return;
        }
        let end = if word { self.next_word_end(self.cursor) } else { self.next_grapheme(self.cursor) };
        if end != self.cursor {
            self.replace(self.cursor, end, "", Edit::Other, 0);
        }
    }

    pub fn snapped(&self, position: usize) -> usize {
        let mut position = position.min(self.text.0.len());
        while position > 0 && !self.grapheme_starts[position] {
            position -= 1;
        }
        position
    }

    pub fn previous_grapheme(&self, position: usize) -> usize {
        if position == 0 {
            return 0;
        }
        let mut position = position - 1;
        while position > 0 && !self.grapheme_starts[position] {
            position -= 1;
        }
        position
    }

    pub fn next_grapheme(&self, position: usize) -> usize {
        let size = self.text.0.len();
        if position >= size {
            return size;
        }
        let mut position = position + 1;
        while position < size && !self.grapheme_starts[position] {
            position += 1;
        }
        position
    }

    /// The start of the word before the position, past any spaces.
    pub fn previous_word_start(&self, position: usize) -> usize {
        let mut position = position;
        while position > 0 && self.is_space_at(self.previous_grapheme(position)) {
            position = self.previous_grapheme(position);
        }
        while position > 0 {
            position = self.previous_grapheme(position);
            if self.word_boundaries[position] {
                break;
            }
        }
        position
    }

    /// The end of the word after the position, past any spaces.
    pub fn next_word_end(&self, position: usize) -> usize {
        let size = self.text.0.len();
        let mut position = position;
        while position < size && self.is_space_at(position) {
            position = self.next_grapheme(position);
        }
        while position < size {
            position = self.next_grapheme(position);
            if self.word_boundaries[position] {
                break;
            }
        }
        position
    }

    /// The word, or run of spaces, around the position.
    pub fn word_at(&self, position: usize) -> (usize, usize) {
        let size = self.text.0.len();
        let mut position = self.snapped(position);
        // At the very end, the word before.
        if position == size && position > 0 {
            position = self.previous_grapheme(position);
        }
        let mut start = position;
        while start > 0 && !self.word_boundaries[start] {
            start = self.previous_grapheme(start);
        }
        let mut end = self.next_grapheme(position);
        while end < size && !self.word_boundaries[end] {
            end = self.next_grapheme(end);
        }
        (start, end)
    }

    pub fn can_undo(&self) -> bool {
        self.undo_index > 0
    }

    pub fn can_redo(&self) -> bool {
        self.undo_index + 1 < self.history.len()
    }

    pub fn undo(&mut self) {
        if !self.can_undo() {
            return;
        }
        // Before the edit undone; its cursor is where that edit left it.
        self.undo_index -= 1;
        self.restore_state();
    }

    pub fn redo(&mut self) {
        if !self.can_redo() {
            return;
        }
        self.undo_index += 1;
        self.restore_state();
    }

    fn restore_state(&mut self) {
        let state = self.history[self.undo_index].clone();
        self.text = state.text.clone();
        self.revision += 1;
        self.cursor = state.cursor;
        self.anchor = state.anchor;
        self.update_boundaries();
        self.last_edit = Edit::None;
    }

    fn is_space_at(&self, position: usize) -> bool {
        self.text.0.get(position..).and_then(|rest| rest.chars().next()).is_some_and(|c| icu::is_whitespace(c as u32))
    }

    fn replace(&mut self, start: usize, end: usize, text: &str, edit: Edit, maximum_length: usize) {
        let text = if maximum_length > 0 { &text[..self.fitting_length(text, start, end, maximum_length)] } else { text };
        if start == end && text.is_empty() {
            return;
        }
        // A new buffer, so the old one is wiped rather than reallocated.
        let old = &self.text.0;
        let mut replaced = String::with_capacity(old.len() - (end - start) + text.len());
        replaced.push_str(&old[..start]);
        replaced.push_str(text);
        replaced.push_str(&old[end..]);
        self.text = Text(replaced);
        self.revision += 1;
        self.cursor = start + text.len();
        self.anchor = self.cursor;
        self.update_boundaries();
        self.record(edit);
    }

    // How much of the text, cut on a grapheme boundary, replaces the range
    // without the whole going over the maximum length.
    fn fitting_length(&self, text: &str, start: usize, end: usize, maximum_length: usize) -> usize {
        let kept = utf16_length(&self.text.0) - utf16_length(&self.text.0[start..end]);
        let room = maximum_length.saturating_sub(kept);
        let mut units = 0;
        let mut fits = 0;
        for c in text.chars() {
            if units + c.len_utf16() > room {
                break;
            }
            units += c.len_utf16();
            fits += c.len_utf8();
        }
        if fits == text.len() || fits == 0 {
            return fits;
        }
        // Back to the start of the grapheme the cut went through.
        let starts = grapheme_starts(text);
        while fits > 0 && !starts[fits] {
            fits -= 1;
        }
        fits
    }

    fn update_boundaries(&mut self) {
        let text = &self.text.0;
        let size = text.len();
        self.grapheme_starts = grapheme_starts(text);
        let mut words = vec![false; size + 1];
        words[0] = true;
        words[size] = true;
        if size > 0 {
            let (mut utf16, offsets) = utf16_and_offsets(text);
            for boundary in icu::word_boundaries(&utf16) {
                if let Some(&offset) = offsets.get(boundary) {
                    if offset <= size {
                        words[offset] = true;
                    }
                }
            }
            for c in utf16.iter_mut() {
                *c = 0;
            }
        }
        self.word_boundaries = words;
    }

    fn record(&mut self, edit: Edit) {
        self.history.truncate(self.undo_index + 1);
        let state = State { text: self.text.clone(), cursor: self.cursor, anchor: self.anchor };
        if edit == Edit::Typing && self.last_edit == Edit::Typing && self.undo_index > 0 {
            self.history[self.undo_index] = state;
        } else {
            self.history.push(state);
            self.undo_index += 1;
            if self.history.len() > HISTORY_LIMIT {
                self.history.remove(0);
                self.undo_index -= 1;
            }
        }
        self.last_edit = edit;
    }
}

// The text in UTF-16, and the UTF-8 offset of each UTF-16 index, the end's
// included.
fn utf16_and_offsets(text: &str) -> (Vec<u16>, Vec<usize>) {
    let mut utf16 = Vec::with_capacity(text.len());
    let mut offsets = Vec::with_capacity(text.len() + 1);
    let mut buffer = [0u16; 2];
    for (offset, c) in text.char_indices() {
        for unit in c.encode_utf16(&mut buffer) {
            utf16.push(*unit);
            offsets.push(offset);
        }
    }
    offsets.push(text.len());
    buffer = [0; 2];
    let _ = buffer;
    (utf16, offsets)
}

// One flag per byte and one past the end: where graphemes start.
fn grapheme_starts(text: &str) -> Vec<bool> {
    let size = text.len();
    let mut starts = vec![false; size + 1];
    starts[0] = true;
    starts[size] = true;
    if size == 0 {
        return starts;
    }
    let (mut utf16, offsets) = utf16_and_offsets(text);
    for boundary in icu::grapheme_boundaries(&utf16) {
        if let Some(&offset) = offsets.get(boundary) {
            starts[offset] = true;
        }
    }
    for c in utf16.iter_mut() {
        *c = 0;
    }
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_text(text: &str) -> EditableText {
        let mut edit = EditableText::new();
        edit.set_text(text);
        edit
    }

    #[test]
    fn moves_by_graphemes() {
        // "e" and a combining acute, then a flag of two regional indicators.
        let edit = with_text("ae\u{301}🇳🇵b");
        assert_eq!(edit.next_grapheme(1), 4);
        assert_eq!(edit.previous_grapheme(4), 1);
        assert_eq!(edit.next_grapheme(4), 12);
        assert_eq!(edit.snapped(2), 1);
    }

    #[test]
    fn words_and_spaces() {
        let edit = with_text("hello  wide world");
        assert_eq!(edit.next_word_end(0), 5);
        assert_eq!(edit.next_word_end(5), 11);
        assert_eq!(edit.previous_word_start(17), 12);
        assert_eq!(edit.previous_word_start(12), 7);
        assert_eq!(edit.word_at(8), (7, 11));
        assert_eq!(edit.word_at(17), (12, 17));
    }

    #[test]
    fn typing_undoes_as_one() {
        let mut edit = EditableText::new();
        for c in ["a", "b", "c"] {
            edit.insert(c, true, 0);
        }
        edit.delete_backward(false);
        assert_eq!(edit.text(), "ab");
        edit.undo();
        assert_eq!(edit.text(), "abc");
        edit.undo();
        assert_eq!(edit.text(), "");
        edit.redo();
        assert_eq!(edit.text(), "abc");
        assert!(edit.can_redo());
    }

    #[test]
    fn cuts_what_goes_over_the_maximum_by_graphemes() {
        let mut edit = with_text("abc");
        edit.insert("de\u{301}f", false, 5);
        assert_eq!(edit.text(), "abcd");
        let mut edit = with_text("");
        edit.insert("😀😀", false, 3);
        assert_eq!(edit.text(), "😀");
    }

    #[test]
    fn selections_replace() {
        let mut edit = with_text("password");
        edit.select(4, 8);
        assert_eq!(edit.selected_text(), "word");
        edit.insert("X", true, 0);
        assert_eq!(edit.text(), "passX");
        assert_eq!(edit.cursor(), 5);
        edit.select_all();
        edit.delete_forward(false);
        assert_eq!(edit.text(), "");
    }
}
