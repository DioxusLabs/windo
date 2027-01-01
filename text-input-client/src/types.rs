use core::ops::Range;
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

use crate::Rect;

/// A selection: a range with a direction.
///
/// `anchor` is the end that stays put when the selection is extended and `focus` is the end that
/// moves (where the caret is drawn). Both are UTF-8 byte offsets into the document. A collapsed
/// selection (`anchor == focus`) is a caret.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Selection {
    pub anchor: usize,
    pub focus: usize,
}

impl Selection {
    pub const fn new(anchor: usize, focus: usize) -> Self {
        Self { anchor, focus }
    }

    /// A collapsed selection.
    pub const fn caret(offset: usize) -> Self {
        Self { anchor: offset, focus: offset }
    }

    pub const fn is_collapsed(&self) -> bool {
        self.anchor == self.focus
    }

    /// The lower end of the selection.
    pub fn start(&self) -> usize {
        self.anchor.min(self.focus)
    }

    /// The upper end of the selection.
    pub fn end(&self) -> usize {
        self.anchor.max(self.focus)
    }

    /// The selected range, ignoring direction.
    pub fn range(&self) -> Range<usize> {
        self.start()..self.end()
    }
}

impl From<Range<usize>> for Selection {
    fn from(range: Range<usize>) -> Self {
        Self::new(range.start, range.end)
    }
}

/// One rectangle of the geometry of a text range, as produced by
/// [`TextInputClient::rects_for_range`](crate::TextInputClient::rects_for_range).
#[derive(Clone, Debug, PartialEq)]
pub struct RangeRect {
    /// The rectangle.
    pub rect: Rect,
    /// The part of the queried range that this rectangle covers.
    pub range: Range<usize>,
    /// Whether the text in this rectangle runs right-to-left.
    pub rtl: bool,
}

/// A caret movement, used both to [move, extend or delete](TextAction) and to
/// [query](crate::TextInputClient::offset_for_movement) where such a movement would end up.
///
/// `Left`/`Right`/`Up`/`Down` and the `Word*`/`Line*` variants are visual and depend on layout;
/// `Backward`/`Forward` and the `Paragraph*`/`Document*` variants are logical.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Movement {
    /// One grapheme cluster towards the start of the document.
    Backward,
    /// One grapheme cluster towards the end of the document.
    Forward,
    /// One grapheme cluster visually left.
    Left,
    /// One grapheme cluster visually right.
    Right,
    /// One line up.
    Up,
    /// One line down.
    Down,
    /// To the previous word boundary in logical order.
    WordBackward,
    /// To the next word boundary in logical order.
    WordForward,
    /// To the word boundary visually to the left.
    WordLeft,
    /// To the word boundary visually to the right.
    WordRight,
    /// To the start of the visual (soft-wrapped) line.
    LineStart,
    /// To the end of the visual (soft-wrapped) line.
    LineEnd,
    /// To the start of the paragraph (hard line).
    ParagraphStart,
    /// To the end of the paragraph (hard line).
    ParagraphEnd,
    /// One page up.
    PageUp,
    /// One page down.
    PageDown,
    /// To the start of the document.
    DocumentStart,
    /// To the end of the document.
    DocumentEnd,
}

/// What the enter key (or the soft keyboard's action button) does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EnterKeyType {
    /// Platform default: a line break in multi-line fields, "done" otherwise.
    #[default]
    Default,
    Done,
    Go,
    Next,
    Previous,
    Search,
    Send,
}

/// An editing command that is not expressed as a text replacement.
///
/// These come from the system (macOS `doCommandBySelector:`, Android `performEditorAction` /
/// `performContextMenuAction` / `sendKeyEvent`, iOS `UIResponder` standard edit actions) and can
/// equally be used by a toolkit to route its own key bindings through the same code path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TextAction {
    /// Collapse the selection and move the caret.
    Move(Movement),
    /// Move the focus of the selection, keeping the anchor.
    Extend(Movement),
    /// Delete the selection if there is one, otherwise the text the movement would traverse.
    Delete(Movement),
    /// Insert a line break at the selection.
    InsertLineBreak,
    /// Insert a tab, or move focus to the next field.
    InsertTab,
    /// Shift+Tab.
    InsertBacktab,
    /// The enter key / action button was activated in a field whose enter key performs the given
    /// action rather than inserting a line break.
    Submit(EnterKeyType),
    SelectAll,
    Cut,
    Copy,
    Paste,
    Undo,
    Redo,
    /// Escape.
    Cancel,
}

/// The kind of content a field holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Purpose {
    #[default]
    Normal,
    /// Sensitive free-form text. The text must not be learned, echoed or suggested.
    Password,
    /// Sensitive digits only.
    Pin,
    /// Digits, sign and decimal separator.
    Number,
    Phone,
    Url,
    Email,
    Search,
    Date,
    Time,
    DateTime,
    /// A terminal emulator.
    Terminal,
}

/// Automatic capitalisation applied by the input method.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AutoCapitalize {
    None,
    Words,
    #[default]
    Sentences,
    Characters,
}

/// Static properties of a text field that input methods adapt to.
///
/// Construct with [`Default`] and assign the fields you need; the struct is non-exhaustive so
/// that properties can be added.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TextInputTraits {
    pub purpose: Purpose,
    /// Whether the field accepts line breaks.
    pub multiline: bool,
    pub auto_capitalize: AutoCapitalize,
    /// Whether the input method may rewrite what was typed.
    pub auto_correct: bool,
    /// Whether the input method may offer completions / predictions.
    pub suggestions: bool,
    /// Whether misspellings may be flagged.
    pub spell_check: bool,
    pub enter_key: EnterKeyType,
    /// The document can be read and selected but not edited.
    pub read_only: bool,
}

impl Default for TextInputTraits {
    fn default() -> Self {
        Self {
            purpose: Purpose::Normal,
            multiline: false,
            auto_capitalize: AutoCapitalize::default(),
            auto_correct: true,
            suggestions: true,
            spell_check: true,
            enter_key: EnterKeyType::Default,
            read_only: false,
        }
    }
}

/// A change to the state that the system reads through
/// [`TextInputClient`](crate::TextInputClient), as reported to the system.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TextInputUpdate {
    /// The text changed. `range` is the replaced byte range in the old document and `new_len`
    /// the byte length of the text now in its place.
    ///
    /// A single contiguous change is enough for every platform: report the smallest range
    /// covering all edits (or `0..old_len` if unknown).
    TextChanged { range: Range<usize>, new_len: usize },
    /// The selection changed.
    SelectionChanged,
    /// Geometry changed (scroll, resize, reflow, window-space offset or scale) without the text
    /// or selection changing.
    LayoutChanged,
    /// [`TextInputClient::traits`](crate::TextInputClient::traits) changed.
    TraitsChanged,
    /// The document was replaced wholesale, or the application abandoned the composition (for
    /// example the user clicked elsewhere while composing). The input method must discard its
    /// state. The application is expected to have ended its composition already.
    Reset,
}

/// The changes reported for a document that the system has not acted on yet. A window keeps
/// one, and an [`UpdateSink`] typically ends in it.
///
/// It stays small without being drained: a change that says nothing new is dropped, a
/// [`Reset`](TextInputUpdate::Reset) replaces everything before it, and so does reaching
/// [`CAPACITY`](Self::CAPACITY).
#[derive(Clone, Debug, Default)]
pub struct UpdateQueue(VecDeque<TextInputUpdate>);

impl UpdateQueue {
    /// The number of changes kept before they are summarised as one `Reset`.
    pub const CAPACITY: usize = 64;

    pub fn new() -> Self {
        Self::default()
    }

    /// Record a change.
    pub fn push(&mut self, update: TextInputUpdate) {
        let repeated = !matches!(update, TextInputUpdate::TextChanged { .. })
            && self.0.back() == Some(&update);
        if repeated {
            return;
        }
        if update == TextInputUpdate::Reset || self.0.len() >= Self::CAPACITY {
            self.0.clear();
            self.0.push_back(TextInputUpdate::Reset);
        } else {
            self.0.push_back(update);
        }
    }

    /// The oldest change that was recorded and not taken yet.
    pub fn pop(&mut self) -> Option<TextInputUpdate> {
        self.0.pop_front()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Where a document reports its changes: a function that hands them to the system.
///
/// A document reports every change, whoever made it: a replacement as
/// [`TextChanged`](TextInputUpdate::TextChanged), a moved caret as
/// [`SelectionChanged`](TextInputUpdate::SelectionChanged), and so on. The system drops the
/// reports of the changes it made itself.
///
/// The function is called while the document is being changed, so it must only record the
/// change. An empty sink drops what it is sent.
#[derive(Clone, Default)]
pub struct UpdateSink(Option<Arc<dyn Fn(TextInputUpdate) + Send + Sync>>);

impl UpdateSink {
    pub fn new(report: impl Fn(TextInputUpdate) + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(report)))
    }

    /// A sink that drops what it is sent.
    pub const fn none() -> Self {
        Self(None)
    }

    /// Report a change.
    pub fn send(&self, update: TextInputUpdate) {
        if let Some(report) = &self.0 {
            report(update);
        }
    }
}

impl fmt::Debug for UpdateSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() { "UpdateSink(..)" } else { "UpdateSink(None)" })
    }
}

/// The state of the on-screen keyboard of a window.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KeyboardState {
    /// Whether the keyboard is on screen.
    pub visible: bool,
    /// The part of the window that the keyboard covers and that the application should scroll
    /// or pad its content out of, in the space the document reports its geometry in.
    ///
    /// `None` while [`visible`](Self::visible) means that the keyboard is shown but there is
    /// no such part: it is outside the window, or it is a floating (undocked) keyboard, such
    /// as the floating keyboard of an iPad, which the user can move and whose position the
    /// platform does not report. A floating keyboard is not told apart from a docked one in
    /// any other way.
    pub occluded: Option<Rect>,
}

impl KeyboardState {
    pub const fn new(visible: bool, occluded: Option<Rect>) -> Self {
        Self { visible, occluded }
    }
}
