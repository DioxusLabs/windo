//! The text that the application has, and how to turn what the IME did to it into events.
//!
//! This doesn't depend on Android, so that `tests/ime_text.rs` can run its tests on any platform.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;
use windo_core::event::Ime;
use windo_core::keyboard::{KeyCode, NamedKey};
use windo_core::window::ImeSurroundingText;

/// How much text next to the cursor has to be the same when the application reports an excerpt.
const MIN_EXCERPT_CONTEXT: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ImeAction {
    Ime(Ime),
    /// Press and release a key.
    Key(NamedKey, KeyCode),
}

impl ImeAction {
    const ARROW_LEFT: Self = Self::Key(NamedKey::ArrowLeft, KeyCode::ArrowLeft);
    const ARROW_RIGHT: Self = Self::Key(NamedKey::ArrowRight, KeyCode::ArrowRight);
    const BACKSPACE: Self = Self::Key(NamedKey::Backspace, KeyCode::Backspace);
    const DELETE: Self = Self::Key(NamedKey::Delete, KeyCode::Delete);
    pub(crate) const ENTER: Self = Self::Key(NamedKey::Enter, KeyCode::Enter);

    pub(crate) fn clear_preedit() -> Self {
        Self::Ime(Ime::Preedit(String::new(), None))
    }
}

/// The state of `GameTextInput`, but with byte offsets instead of Java's UTF-16 offsets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EditorState {
    pub(crate) text: String,
    pub(crate) selection: Range<usize>,
    pub(crate) composing: Option<Range<usize>>,
}

impl EditorState {
    /// Converts Java's text and offsets, leaving out surrogates that aren't part of a pair.
    ///
    /// Also returns whether there were any.
    pub(crate) fn from_utf16(
        units: &[u16],
        selection: Range<usize>,
        composing: Option<Range<usize>>,
    ) -> (Self, bool) {
        let mut text = String::with_capacity(units.len());
        let mut unpaired = false;
        // The byte offset of each UTF-16 offset
        let mut offsets = Vec::with_capacity(units.len() + 1);
        for c in char::decode_utf16(units.iter().copied()) {
            let (c, utf16_len) = c.map_or((None, 1), |c| (Some(c), c.len_utf16()));
            offsets.extend(std::iter::repeat_n(text.len(), utf16_len));
            unpaired |= c.is_none();
            text.extend(c);
        }
        let to_bytes = |range: Range<usize>| {
            let [start, end] = [range.start.min(range.end), range.start.max(range.end)]
                .map(|offset| offsets.get(offset).copied().unwrap_or(text.len()));
            start..end
        };
        let selection = to_bytes(selection);
        let composing = composing.map(to_bytes).filter(|range| !range.is_empty());
        (Self { text, selection, composing }, unpaired)
    }

    pub(crate) fn same_text(&self, other: &Self) -> bool {
        self.text == other.text && self.selection == other.selection
    }
}

pub(crate) fn utf16_to_byte_offset(text: &str, utf16_offset: usize) -> usize {
    let mut utf16_len = 0;
    for (byte_offset, c) in text.char_indices() {
        if utf16_len >= utf16_offset {
            return byte_offset;
        }
        utf16_len += c.len_utf16();
    }
    text.len()
}

pub(crate) fn byte_to_utf16_offset(text: &str, byte_offset: usize) -> usize {
    text[..byte_offset].encode_utf16().count()
}

fn common_prefix_len(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(a, b)| a == b).map(|(c, _)| c.len_utf8()).sum()
}

fn common_suffix_len(a: &str, b: &str) -> usize {
    a.chars()
        .rev()
        .zip(b.chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum()
}

/// How much text has to be deleted and inserted in one place to turn `a` into `b`.
pub(crate) fn edit_size(a: &str, b: &str) -> usize {
    let prefix = common_prefix_len(a, b);
    let suffix = common_suffix_len(&a[prefix..], &b[prefix..]);
    a.len() + b.len() - 2 * (prefix + suffix)
}

/// The start of the grapheme cluster that `offset` is in, or `offset` if it is between two.
fn grapheme_start(text: &str, offset: usize) -> usize {
    text.grapheme_indices(true)
        .map(|(start, _)| start)
        .chain([text.len()])
        .take_while(|start| *start <= offset)
        .last()
        .unwrap_or(0)
}

/// The end of the grapheme cluster that `offset` is in, or `offset` if it is between two.
fn grapheme_end(text: &str, offset: usize) -> usize {
    text.grapheme_indices(true)
        .map(|(start, _)| start)
        .find(|start| *start >= offset)
        .unwrap_or(text.len())
}

/// The text that the application has, assuming it applied all events we sent.
#[derive(Debug, Default)]
pub(crate) struct TextModel {
    /// The text, excluding the preedit.
    pub(crate) text: String,
    pub(crate) selection: Range<usize>,
    pub(crate) preedit: String,
    preedit_cursor: Option<(usize, usize)>,
    /// Whether the application reports its text to us.
    pub(crate) surrounding_text: bool,
}

impl TextModel {
    pub(crate) fn new(surrounding_text: Option<&ImeSurroundingText>) -> Self {
        let mut model = Self { surrounding_text: surrounding_text.is_some(), ..Default::default() };
        if let Some(surrounding_text) = surrounding_text {
            model.text = surrounding_text.text().to_owned();
            model.selection = selection_range(surrounding_text);
        }
        model
    }

    pub(crate) fn editor_state(&self) -> EditorState {
        EditorState { text: self.text.clone(), selection: self.selection.clone(), composing: None }
    }

    /// Whether the application has the same text around the cursor as the model.
    ///
    /// The application can only report an excerpt of a long text, which may move with the cursor,
    /// so this ignores what is cut off far from the cursor.
    pub(crate) fn matches(&self, surrounding_text: &ImeSurroundingText) -> bool {
        let (text, selection) = (surrounding_text.text(), selection_range(surrounding_text));
        let (before, other_before) = (&self.text[..self.selection.start], &text[..selection.start]);
        let (after, other_after) = (&self.text[self.selection.end..], &text[selection.end..]);

        let is_cut_off = |kept: usize, a: &str, b: &str| {
            kept >= MIN_EXCERPT_CONTEXT && kept == a.len().min(b.len())
        };
        self.text[self.selection.clone()] == text[selection]
            && (before == other_before
                || is_cut_off(common_suffix_len(before, other_before), before, other_before))
            && (after == other_after
                || is_cut_off(common_prefix_len(after, other_after), after, other_after))
    }

    /// Updates the model to `new`, returning what the application has to do to follow.
    pub(crate) fn apply(&mut self, new: &EditorState) -> Vec<ImeAction> {
        let mut actions = Vec::new();
        if let Some(cursor) = self.unreported_cursor(new) {
            self.move_cursor(cursor, &mut actions);
        }
        if !self.apply_preedit(new, &mut actions) {
            self.apply_edit(new, &mut actions);
            if !self.selection_matches(new) {
                self.move_cursor(new.selection.start, &mut actions);
            }
        }
        actions
    }

    /// Where the IME moved the cursor to before making an edit.
    ///
    /// `GameTextInput` doesn't report it when the IME only changes the selection, so we learn about
    /// it with the next edit.
    fn unreported_cursor(&self, new: &EditorState) -> Option<usize> {
        if !self.preedit.is_empty() || !self.selection.is_empty() || self.text == new.text {
            return None;
        }

        if let Some(composing) = &new.composing {
            let before = &new.text[..composing.start];
            let after = &new.text[composing.end..];
            if self.text.strip_prefix(before) == Some(after) {
                return Some(composing.start);
            }
        }

        let before = &new.text[..new.selection.start];
        let after = &new.text[new.selection.end..];
        let text_before = self.text.strip_suffix(after)?;
        let deleted_after_cursor = before == &self.text[..self.selection.start];
        let inserted_or_deleted =
            before.starts_with(text_before) || text_before.starts_with(before);
        (!deleted_after_cursor && inserted_or_deleted).then_some(text_before.len())
    }

    /// Handles text being composed at the cursor, possibly after committing some text.
    ///
    /// Android IMEs also compose text that was committed before, such as the word at the cursor.
    /// That can't be a preedit, which is never part of the application's text, so this returns
    /// `false` for it and the changes the IME makes are applied as edits instead.
    fn apply_preedit(&mut self, new: &EditorState, actions: &mut Vec<ImeAction>) -> bool {
        let Some(composing) = new.composing.clone() else { return false };
        let before = &new.text[..composing.start];
        let after = &new.text[composing.end..];
        let Some(committed) = before.strip_prefix(&self.text[..self.selection.start]) else {
            return false;
        };
        if after != &self.text[self.selection.end..] {
            return false;
        }

        let preedit = &new.text[composing.clone()];
        let to_preedit_offset =
            |offset: usize| offset.clamp(composing.start, composing.end) - composing.start;
        let cursor =
            Some((to_preedit_offset(new.selection.start), to_preedit_offset(new.selection.end)));

        if !committed.is_empty() {
            self.commit(committed, actions);
        }
        if self.preedit != preedit || self.preedit_cursor != cursor {
            actions.push(ImeAction::Ime(Ime::Preedit(preedit.to_owned(), cursor)));
        }

        self.text = format!("{before}{after}");
        self.selection = composing.start..composing.start;
        self.preedit = preedit.to_owned();
        self.preedit_cursor = cursor;
        true
    }

    fn apply_edit(&mut self, new: &EditorState, actions: &mut Vec<ImeAction>) {
        if new.text == self.text {
            actions.extend(self.clear_preedit());
            return;
        }

        // Find the edit that leaves the cursor where the IME has it, if possible.
        let before = &self.text[..self.selection.start];
        let after = &self.text[self.selection.end..];
        let mut kept_after = common_suffix_len(after, &new.text[new.selection.end..]);
        let mut kept_before = common_prefix_len(before, &new.text[..new.text.len() - kept_after]);

        let deletes = kept_before < before.len() || kept_after < after.len();
        if deletes && !self.surrounding_text {
            // Key presses delete whole grapheme clusters, so what the IME kept of them has to be
            // inserted again.
            kept_before = grapheme_start(before, kept_before);
            kept_after = after.len() - grapheme_end(after, after.len() - kept_after);
        }

        let cursor = new.text.len() - kept_after;
        let deleted_before = &before[kept_before..];
        let deleted_after = &after[..after.len() - kept_after];
        let inserted = &new.text[kept_before..cursor];
        let had_selection = !self.selection.is_empty();
        let (before_bytes, after_bytes) = (deleted_before.len(), deleted_after.len());
        let before_count = deleted_before.graphemes(true).count();
        let after_count = deleted_after.graphemes(true).count();

        if deletes {
            actions.extend(self.clear_preedit());
            if self.surrounding_text {
                actions.push(ImeAction::Ime(Ime::DeleteSurrounding { before_bytes, after_bytes }));
            } else {
                // The application didn't tell us about its text, so it may not be what we think
                // it is, and byte counts could split a character.
                actions.extend(std::iter::repeat_n(ImeAction::BACKSPACE, before_count));
                actions.extend(std::iter::repeat_n(ImeAction::DELETE, after_count));
            }
        }

        if !inserted.is_empty() {
            self.commit(inserted, actions);
        } else {
            actions.extend(self.clear_preedit());
            if had_selection {
                actions.push(ImeAction::BACKSPACE);
            }
        }

        self.text = new.text.clone();
        self.selection = cursor..cursor;
    }

    /// Whether the selection is the same as in `new`, or can't be made the same.
    fn selection_matches(&self, new: &EditorState) -> bool {
        // There is no event for the IME selecting text.
        !new.selection.is_empty() || self.selection == new.selection
    }

    /// Moves the cursor with arrow keys, since there is no event for the IME moving the cursor.
    ///
    /// `GameTextInput` also handles the arrow keys of hardware keyboards like this.
    fn move_cursor(&mut self, target: usize, actions: &mut Vec<ImeAction>) {
        let mut cursor = self.selection.start;
        if !self.selection.is_empty() {
            // The first key press only collapses the selection.
            if target >= self.selection.end {
                actions.push(ImeAction::ARROW_RIGHT);
                cursor = self.selection.end;
            } else {
                actions.push(ImeAction::ARROW_LEFT);
            }
        }
        // Applications move the cursor by grapheme cluster, but Android may move it into one.
        let boundaries = self.text.grapheme_indices(true).map(|(offset, _)| offset);
        let (key, count) = if target < cursor {
            let crossed = boundaries.filter(|offset| (target..cursor).contains(offset));
            (ImeAction::ARROW_LEFT, crossed.count())
        } else {
            let crossed = boundaries
                .chain([self.text.len()])
                .filter(|offset| *offset > cursor && *offset <= target);
            (ImeAction::ARROW_RIGHT, crossed.count())
        };
        actions.extend(std::iter::repeat_n(key, count));
        self.selection = target..target;
    }

    /// Commits `text`, which also clears the preedit.
    fn commit(&mut self, text: &str, actions: &mut Vec<ImeAction>) {
        // IMEs insert a newline for the Enter key, but applications expect a key press for it.
        let (text, enter) = match text.strip_suffix('\n') {
            Some(line) if !line.contains('\n') => (line, true),
            _ => (text, false),
        };
        if text.is_empty() {
            actions.extend(self.clear_preedit());
        } else {
            actions.push(ImeAction::Ime(Ime::Commit(text.to_owned())));
            self.take_preedit();
        }
        if enter {
            actions.push(ImeAction::ENTER);
        }
    }

    /// Makes the preedit part of the text, while the IME may still be composing it.
    pub(crate) fn commit_preedit(&mut self, actions: &mut Vec<ImeAction>) {
        let preedit = self.take_preedit();
        if preedit.is_empty() {
            return;
        }
        self.text.replace_range(self.selection.clone(), &preedit);
        let cursor = self.selection.start + preedit.len();
        self.selection = cursor..cursor;
        actions.push(ImeAction::Ime(Ime::Commit(preedit)));
    }

    /// Removes the preedit, returning what the application has to do to follow.
    pub(crate) fn clear_preedit(&mut self) -> Option<ImeAction> {
        (!self.take_preedit().is_empty()).then(ImeAction::clear_preedit)
    }

    fn take_preedit(&mut self) -> String {
        self.preedit_cursor = None;
        std::mem::take(&mut self.preedit)
    }
}

fn selection_range(surrounding_text: &ImeSurroundingText) -> Range<usize> {
    let (cursor, anchor) = (surrounding_text.cursor(), surrounding_text.anchor());
    cursor.min(anchor)..cursor.max(anchor)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses `|` as the cursor, `<>` as the selection and `[]` as the composing region.
    fn editor(marked: &str) -> EditorState {
        let mut state = EditorState::default();
        let mut composing_start = 0;
        for c in marked.chars() {
            let offset = state.text.len();
            match c {
                '|' => state.selection = offset..offset,
                '<' => state.selection.start = offset,
                '>' => state.selection.end = offset,
                '[' => composing_start = offset,
                ']' => state.composing = Some(composing_start..offset),
                c => state.text.push(c),
            }
        }
        state
    }

    fn model(marked: &str) -> TextModel {
        let EditorState { text, selection, .. } = editor(marked);
        TextModel { text, selection, surrounding_text: true, ..Default::default() }
    }

    fn commit(text: &str) -> ImeAction {
        ImeAction::Ime(Ime::Commit(text.into()))
    }

    fn preedit(text: &str, cursor: usize) -> ImeAction {
        ImeAction::Ime(Ime::Preedit(text.into(), Some((cursor, cursor))))
    }

    fn delete(before_bytes: usize, after_bytes: usize) -> ImeAction {
        ImeAction::Ime(Ime::DeleteSurrounding { before_bytes, after_bytes })
    }

    #[track_caller]
    fn check(model: &mut TextModel, new: &str, expected: &[ImeAction]) {
        assert_eq!(model.apply(&editor(new)), expected, "applying {new:?}");
        assert_eq!(model.apply(&editor(new)), [], "applying {new:?} again");
    }

    #[test]
    fn compose_and_commit() {
        let mut model = model("a |b");
        check(&mut model, "a [h|]b", &[preedit("h", 1)]);
        check(&mut model, "a [hé|]b", &[preedit("hé", 3)]);
        check(&mut model, "a [h|é]b", &[preedit("hé", 1)]);
        check(&mut model, "a hé |b", &[commit("hé ")]);
    }

    #[test]
    fn cancel_composition() {
        let mut model = model("a|");
        check(&mut model, "a[b|]", &[preedit("b", 1)]);
        check(&mut model, "a|", &[ImeAction::clear_preedit()]);
    }

    #[test]
    fn partial_commit() {
        let mut model = model("|");
        check(&mut model, "[かなじ|]", &[preedit("かなじ", 9)]);
        check(&mut model, "かな[じ|]", &[commit("かな"), preedit("じ", 3)]);
    }

    #[test]
    fn recompose_committed_text() {
        let mut model = model("hello |");
        check(&mut model, "[hello|]", &[delete(1, 0)]);
        check(&mut model, "[hell|]", &[delete(1, 0)]);
        check(&mut model, "[help|]", &[delete(1, 0), commit("p")]);
        check(&mut model, "help |", &[commit(" ")]);
        check(&mut model, "help [m|]", &[preedit("m", 1)]);
    }

    #[test]
    fn composition_grows_into_committed_text() {
        let mut model = model("he|");
        check(&mut model, "he[llo|]", &[preedit("llo", 3)]);
        check(&mut model, "[hello|]", &[commit("llo")]);
    }

    #[test]
    fn delete_repeated_characters() {
        check(&mut model("aa|a"), "a|a", &[delete(1, 0)]);
        check(&mut model("a|aa"), "a|a", &[delete(0, 1)]);
        check(&mut model("a😀|"), "a|", &[delete(4, 0)]);
    }

    #[test]
    fn delete_without_surrounding_text() {
        let mut model = TextModel::default();
        check(&mut model, "é😀|", &[commit("é😀")]);
        check(&mut model, "|", &[ImeAction::BACKSPACE, ImeAction::BACKSPACE]);
    }

    #[test]
    fn replace_selection() {
        check(&mut model("a<bc>d"), "ax|d", &[commit("x")]);
        check(&mut model("a<bc>d"), "a|d", &[ImeAction::BACKSPACE]);
        check(&mut model("a<bc>d"), "a[x|]d", &[preedit("x", 1)]);
    }

    #[test]
    fn select_then_delete() {
        let mut model = model("one two|");
        check(&mut model, "one <two>", &[]);
        check(&mut model, "one |", &[delete(3, 0)]);
    }

    #[test]
    fn edit_after_unreported_cursor_move() {
        const LEFT: ImeAction = ImeAction::ARROW_LEFT;
        check(&mut model("한국|"), "한[ㄱ|]국", &[LEFT, preedit("ㄱ", 3)]);
        check(&mut model("中古|"), "中x|古", &[LEFT, commit("x")]);
        check(&mut model("abc|"), "a|c", &[LEFT, delete(1, 0)]);
        check(&mut model("a|b"), "ab |", &[ImeAction::ARROW_RIGHT, commit(" ")]);
    }

    #[test]
    fn move_cursor() {
        let mut model = model("aéb|");
        check(&mut model, "a|éb", &[ImeAction::ARROW_LEFT, ImeAction::ARROW_LEFT]);
        check(&mut model, "aé|b", &[ImeAction::ARROW_RIGHT]);
    }

    #[test]
    fn collapse_selection() {
        check(&mut model("a<bc>d"), "a|bcd", &[ImeAction::ARROW_LEFT]);
        check(&mut model("a<bc>d"), "abc|d", &[ImeAction::ARROW_RIGHT]);
    }

    #[test]
    fn newline_is_enter() {
        let mut model = model("|");
        check(&mut model, "[a|]", &[preedit("a", 1)]);
        check(&mut model, "a\n|", &[commit("a"), ImeAction::ENTER]);
        check(&mut model, "a\nb\nc\n|", &[commit("b\nc\n")]);
    }

    #[test]
    fn commit_preedit_while_composing() {
        let mut model = model("x|y");
        check(&mut model, "x[ab|]y", &[preedit("ab", 2)]);
        let mut actions = Vec::new();
        model.commit_preedit(&mut actions);
        assert_eq!(actions, [commit("ab")]);
        check(&mut model, "x[ab|]y", &[]);
        check(&mut model, "xab|y", &[]);
        check(&mut model, "xabc|y", &[commit("c")]);
    }

    #[test]
    fn grapheme_clusters() {
        const LEFT: ImeAction = ImeAction::ARROW_LEFT;
        let family = "👨\u{200d}👩\u{200d}👧";
        check(&mut model(&format!("a{family}|")), &format!("a|{family}"), &[LEFT]);
        check(&mut model("क्षि|"), "|क्षि", &[LEFT]);

        // One code point at a time, like the arrow keys of hardware keyboards
        let mut by_code_point = model("e\u{301}|");
        check(&mut by_code_point, "e|\u{301}", &[]);
        check(&mut by_code_point, "|e\u{301}", &[LEFT]);

        let mut without_surrounding_text = model(&format!("a{family}|"));
        without_surrounding_text.surrounding_text = false;
        check(&mut without_surrounding_text, "a|", &[ImeAction::BACKSPACE]);
    }

    #[test]
    fn match_excerpts() {
        let text: String = ('a'..='z').cycle().take(6000).collect();
        let excerpt = |range: Range<usize>, cursor: usize| {
            let cursor = cursor - range.start;
            ImeSurroundingText::new(text[range].to_owned(), cursor, cursor).unwrap()
        };
        let model = TextModel::new(Some(&excerpt(1000..4000, 2500)));
        assert!(model.matches(&excerpt(1000..4000, 2500)));
        assert!(model.matches(&excerpt(1010..4010, 2500)));
        assert!(model.matches(&excerpt(990..3990, 2500)));
        // The cursor moved
        assert!(!model.matches(&excerpt(1000..4000, 2510)));
        // Too little in common to assume that the rest is still there
        assert!(!model.matches(&excerpt(2400..4000, 2500)));
        assert!(!model.matches(&excerpt(2500..2500, 2500)));

        let model = TextModel::new(Some(&ImeSurroundingText::new("abc".into(), 3, 3).unwrap()));
        assert!(!model.matches(&ImeSurroundingText::new("bc".into(), 2, 2).unwrap()));
        assert!(!model.matches(&ImeSurroundingText::new(String::new(), 0, 0).unwrap()));
    }

    #[test]
    fn delete_part_of_grapheme_cluster() {
        const BACKSPACE: ImeAction = ImeAction::BACKSPACE;
        let without_surrounding_text =
            |marked: &str| TextModel { surrounding_text: false, ..model(marked) };

        let mut text = without_surrounding_text("ae\u{301}|");
        check(&mut text, "ae|", &[BACKSPACE, commit("e")]);
        check(&mut text, "a|", &[BACKSPACE]);

        let mut text = without_surrounding_text("|e\u{301}x");
        check(&mut text, "|\u{301}x", &[
            ImeAction::DELETE,
            commit("\u{301}"),
            ImeAction::ARROW_LEFT,
        ]);

        // Nothing is deleted
        check(&mut without_surrounding_text("e|"), "e\u{301}|", &[commit("\u{301}")]);

        check(&mut model("ae\u{301}|"), "ae|", &[delete(2, 0)]);
    }

    #[test]
    fn unpaired_surrogates() {
        let units: Vec<u16> = "aé😀b".encode_utf16().collect();
        let (state, unpaired) = EditorState::from_utf16(&units, 4..4, Some(2..4));
        assert_eq!((state, unpaired), (editor("aé[😀|]b"), false));

        let (state, unpaired) = EditorState::from_utf16(&units[..3], 3..3, Some(2..3));
        assert_eq!((state, unpaired), (editor("aé|"), true));

        let (state, unpaired) = EditorState::from_utf16(&units[3..], 1..1, None);
        assert_eq!((state, unpaired), (editor("|b"), true));

        assert_eq!(EditorState::from_utf16(&[], 0..0, None), (EditorState::default(), false));
    }

    #[test]
    fn edit_sizes() {
        assert_eq!(edit_size("two", "two"), 0);
        assert_eq!(edit_size("", "one"), 3);
        assert_eq!(edit_size("aa", "aaa"), 1);
        assert_eq!(edit_size("one two", "one too"), 2);
    }
}
