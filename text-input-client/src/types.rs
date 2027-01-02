use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use crate::{Rect, TextInputClient};

/// Which of the two lines a caret belongs to at a soft wrap.
///
/// The end of one visual line and the start of the next are the same offset there, and the same
/// goes for the two sides of a change in text direction. Everywhere else it makes no difference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Affinity {
    /// The caret belongs to the text after it: at a soft wrap, the start of the lower line.
    #[default]
    Downstream,
    /// The caret belongs to the text before it: at a soft wrap, the end of the upper line.
    Upstream,
}

/// A caret position: a UTF-8 byte offset into the document and its [`Affinity`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Caret {
    pub offset: usize,
    pub affinity: Affinity,
}

impl Caret {
    pub const fn new(offset: usize, affinity: Affinity) -> Self {
        Self { offset, affinity }
    }
}

impl From<usize> for Caret {
    /// A caret that belongs to the text after it.
    fn from(offset: usize) -> Self {
        Self::new(offset, Affinity::Downstream)
    }
}

/// A selection: a range with a direction.
///
/// `anchor` is the end that stays put when the selection is extended and `focus` is the end that
/// moves (where the caret is drawn). Both are UTF-8 byte offsets into the document. A collapsed
/// selection (`anchor == focus`) is a caret.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Selection {
    pub anchor: usize,
    pub focus: usize,
    /// The affinity of the caret at `focus`.
    pub affinity: Affinity,
}

impl Selection {
    /// A selection whose caret belongs to the text after it.
    pub const fn new(anchor: usize, focus: usize) -> Self {
        Self { anchor, focus, affinity: Affinity::Downstream }
    }

    /// A collapsed selection whose caret belongs to the text after it.
    pub const fn caret(offset: usize) -> Self {
        Self::new(offset, offset)
    }

    /// The selection from `anchor` to the caret `focus`.
    pub const fn to_caret(anchor: usize, focus: Caret) -> Self {
        Self { anchor, focus: focus.offset, affinity: focus.affinity }
    }

    pub const fn with_affinity(mut self, affinity: Affinity) -> Self {
        self.affinity = affinity;
        self
    }

    /// The caret at `focus`.
    pub const fn focus_caret(&self) -> Caret {
        Caret::new(self.focus, self.affinity)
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

impl From<Caret> for Selection {
    fn from(caret: Caret) -> Self {
        Self::to_caret(caret.offset, caret)
    }
}

/// One rectangle of the geometry of a text range, as produced by
/// [`TextInputClient::rects_for_range`](crate::TextInputClient::rects_for_range).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct RangeRect {
    /// The rectangle.
    pub rect: Rect,
    /// The part of the queried range that this rectangle covers.
    pub range: Range<usize>,
    /// Whether the text in this rectangle runs right-to-left.
    pub rtl: bool,
}

impl RangeRect {
    pub const fn new(rect: Rect, range: Range<usize>, rtl: bool) -> Self {
        Self { rect, range, rtl }
    }
}

/// A caret movement, used both to [move, extend or delete](TextAction) and to
/// [query](crate::TextInputClient::offset_for_movement) where such a movement would end up.
///
/// The variants named after a direction on screen (`Left`, `Right`, `Up`, `Down`, `WordLeft`,
/// `WordRight`, `Page*`) and the `Line*` variants are visual and depend on layout. `Backward`,
/// `Forward`, `WordBackward`, `WordForward` and the `Paragraph*` and `Document*` variants are
/// logical.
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

impl TextInputTraits {
    /// Whether the content is a secret: a password or a PIN.
    ///
    /// Adapters give input methods no text of such a field, neither around the caret nor selected
    /// nor by range: an input method may store it or send it elsewhere. Say that there is none
    /// rather than nothing at all, so that an input method drops what it knew of another field.
    pub const fn is_secret(&self) -> bool {
        matches!(self.purpose, Purpose::Password | Purpose::Pin)
    }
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

/// A change to the text of a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextChange {
    /// One range of text was replaced. See [`new`](Self::new).
    Replaced {
        /// The replaced byte range, in the document before the change.
        range: Range<usize>,
        /// The length in bytes of the text now in its place.
        new_len: usize,
        /// How many UTF-16 code units longer the document became (negative: shorter).
        ///
        /// This is what an adapter that counts in UTF-16 cannot find out afterwards: in the
        /// changed document it can only look up where the new text ends. The replaced range ended
        /// at that offset minus this.
        utf16_delta: isize,
    },
    /// Any of the text may be different. Prefer [`Replaced`](Self::Replaced), since input methods
    /// can keep little of their state across this one.
    Everything,
}

impl TextChange {
    /// The replacement of `removed`, the text that was at `start`, with `inserted`.
    pub fn new(start: usize, removed: &str, inserted: &str) -> Self {
        let utf16 = |text: &str| text.chars().map(char::len_utf16).sum::<usize>() as isize;
        Self::Replaced {
            range: start..start + removed.len(),
            new_len: inserted.len(),
            utf16_delta: utf16(inserted) - utf16(removed),
        }
    }

    /// The length after this change of a document that was `len` bytes long, if that is known and
    /// possible.
    pub(crate) fn new_document_len(&self, len: usize) -> Option<usize> {
        match self {
            Self::Replaced { range, new_len, .. } => {
                len.checked_sub(range.len())?.checked_add(*new_len)
            },
            Self::Everything => None,
        }
    }

    /// The smallest single change that covers this one followed by `next`.
    #[must_use]
    pub fn then(&self, next: &Self) -> Self {
        let (
            Self::Replaced { range, new_len, utf16_delta },
            Self::Replaced { range: next_range, new_len: next_len, utf16_delta: next_delta },
        ) = (self, next)
        else {
            return Self::Everything;
        };
        // The end of what this inserted, in the document that `next` changes.
        let inserted_end = range.start + new_len;
        let start = range.start.min(next_range.start);
        // The end of the combined change in the document between the two.
        let end = inserted_end.max(next_range.end);
        Self::Replaced {
            range: start..range.end + (end - inserted_end),
            new_len: end - start - next_range.len() + next_len,
            utf16_delta: utf16_delta + next_delta,
        }
    }
}

/// A change to the state that the system reads through
/// [`TextInputClient`](crate::TextInputClient), as reported to the system.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TextInputUpdate {
    /// The text changed. The selection and the composition may have changed with it: they need no
    /// report of their own.
    TextChanged(TextChange),
    /// The selection changed.
    SelectionChanged,
    /// The composition changed or ended without the text changing, for example because the user
    /// clicked elsewhere while composing. The input method abandons what it was composing if
    /// there is no composition any more.
    CompositionChanged,
    /// Geometry changed (scroll, resize, reflow, window-space offset or scale) without the text
    /// or selection changing.
    LayoutChanged,
    /// [`TextInputClient::traits`](crate::TextInputClient::traits) changed.
    TraitsChanged,
    /// The system has a different document to work with: another text field got focus, none has
    /// focus any more, or the content was replaced by something unrelated. The input method
    /// discards all its state, which the user can notice, so this is not for edits.
    ///
    /// Report it right when that happens: what the input method asked for until then is not
    /// applied to the other document. End the composition of a document that is left first, since
    /// the input method no longer can.
    Reset,
}

/// What was reported of a document that the system has not acted on yet. A window keeps one, and
/// an [`UpdateSink`] typically ends in it.
///
/// Reports are merged as they come in, so this stays small without being drained.
///
/// It also tells work for one document from work for the next. An adapter that can't carry out a
/// request of the input method at once (the application is busy, or it came from another thread)
/// keeps [`generation`](Self::generation) or [`revision`](Self::revision) with it, and drops it if
/// that is a different one when its turn comes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PendingUpdates {
    /// All changes to the text, as one.
    pub text: Option<TextChange>,
    /// [`TextInputUpdate::SelectionChanged`] was reported.
    pub selection: bool,
    /// [`TextInputUpdate::CompositionChanged`] was reported.
    pub composition: bool,
    /// [`TextInputUpdate::LayoutChanged`] was reported.
    pub layout: bool,
    /// [`TextInputUpdate::TraitsChanged`] was reported.
    pub traits: bool,
    /// [`TextInputUpdate::Reset`] was reported, which makes what came before it irrelevant.
    pub reset: bool,
    generation: u64,
    revision: u64,
}

impl PendingUpdates {
    pub fn new() -> Self {
        Self::default()
    }

    /// A number that is another one after every [`TextInputUpdate::Reset`], from the moment that is
    /// recorded. [`take`](Self::take) does not change it.
    ///
    /// It identifies the document that an input connection, or an edit at the caret, is for.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// A number that is another one after every change to the text and every
    /// [`TextInputUpdate::Reset`], from the moment that is recorded. [`take`](Self::take) does not
    /// change it.
    ///
    /// It identifies the text that offsets are for, such as those in an edit of a given range. The
    /// edits of the input method itself change it too.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Record a change.
    pub fn push(&mut self, update: TextInputUpdate) {
        match update {
            TextInputUpdate::TextChanged(change) => {
                self.revision += 1;
                self.text = Some(match &self.text {
                    Some(text) => text.then(&change),
                    None => change,
                });
            },
            TextInputUpdate::SelectionChanged => self.selection = true,
            TextInputUpdate::CompositionChanged => self.composition = true,
            TextInputUpdate::LayoutChanged => self.layout = true,
            TextInputUpdate::TraitsChanged => self.traits = true,
            TextInputUpdate::Reset => {
                *self = Self {
                    reset: true,
                    generation: self.generation + 1,
                    revision: self.revision + 1,
                    ..Self::default()
                };
            },
        }
    }

    /// Record everything in `later`, which was reported after what was [taken](Self::take) here.
    pub fn append(&mut self, later: Self) {
        self.generation = self.generation.max(later.generation);
        self.revision = self.revision.max(later.revision);
        if later.reset {
            let (generation, revision) = (self.generation, self.revision);
            *self = Self { generation, revision, ..later };
            return;
        }
        if let Some(change) = later.text {
            self.text = Some(self.text.as_ref().map_or(change.clone(), |text| text.then(&change)));
        }
        self.selection |= later.selection;
        self.composition |= later.composition;
        self.layout |= later.layout;
        self.traits |= later.traits;
    }

    /// Take what was recorded, leaving nothing.
    pub fn take(&mut self) -> Self {
        let (generation, revision) = (self.generation, self.revision);
        std::mem::replace(self, Self { generation, revision, ..Self::default() })
    }

    pub fn is_empty(&self) -> bool {
        let Self {
            text,
            selection,
            composition,
            layout,
            traits,
            reset,
            generation: _,
            revision: _,
        } = self;
        text.is_none() && !(*selection || *composition || *layout || *traits || *reset)
    }

    /// Drop the reports that `edit`, which the input method asked for, accounts for. Returns
    /// whether the document made the edit as asked.
    ///
    /// These are the updates reported while `edit` was made. What remains is what the document
    /// did beyond that, and has to be passed on to the input method like any other change:
    ///
    /// - After `true`, it is relative to the document *after* the edit, which is what an input
    ///   method expects that goes on as if its edit was made.
    /// - After `false`, it is relative to the document *before* the edit. The document refused the
    ///   edit, or part of it, or filtered or reformatted the text, or there is another document
    ///   now. Tell the input method that the edit failed and pass on what remains, or if it can't
    ///   be told that, restart it, also when nothing remains.
    ///
    /// If the reports can't be right, because the length of the document is another one than they
    /// add up to, [`TextChange::Everything`] takes their place.
    #[must_use]
    pub fn acknowledge(&mut self, edit: &Edit, client: &dyn TextInputClient) -> bool {
        if self.reset {
            return false;
        }
        let new_len = match &self.text {
            None => Some(edit.old_len),
            Some(change) => change.new_document_len(edit.old_len),
        };
        if new_len != Some(client.len()) {
            self.text = Some(TextChange::Everything);
        }
        if !edit.accepted {
            return false;
        }
        if let Some(asked) = &edit.text {
            if !is_as_asked(asked, &edit.inserted, self.text.as_ref(), client) {
                // The document claims to have made the edit but did not report it.
                self.text.get_or_insert(TextChange::Everything);
                return false;
            }
            self.text = None;
        }
        // The caret's affinity is the document's to choose.
        let (selection, wanted) = (client.selection(), edit.selection);
        self.selection = (selection.anchor, selection.focus) != (wanted.anchor, wanted.focus);
        self.composition = client.composition() != edit.composition;
        true
    }
}

/// Whether `reported` is the change `asked`, which put `inserted` in the document, or only the part
/// of it that made a difference.
fn is_as_asked(
    asked: &TextChange,
    inserted: &str,
    reported: Option<&TextChange>,
    client: &dyn TextInputClient,
) -> bool {
    let TextChange::Replaced { range, new_len, .. } = asked else {
        return false;
    };
    let same_growth = match reported {
        None => range.len() == *new_len,
        Some(TextChange::Everything) => false,
        // A change of the same growth inside `range` leaves everything outside of it alone.
        Some(TextChange::Replaced { range: part, new_len: part_len, .. }) => {
            range.start <= part.start
                && part.end <= range.end
                && range.len() + part_len == part.len() + new_len
        },
    };
    same_growth && client.text(range.start..range.start + new_len) == inserted
}

/// An edit as the input method asked for it: what the document looks like if it did exactly that.
///
/// The edits of [`TextInputClientExt`](crate::TextInputClientExt) return one, for
/// [`PendingUpdates::acknowledge`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Edit {
    /// What [`TextInputClient::replace`] returned: `false` if the document did not change the text
    /// as asked. It has its own selection and composition then, not the ones below.
    ///
    /// That does not mean that nothing changed: the document can have inserted something else, or
    /// have done one of the two deletions of
    /// [`delete_surrounding`](crate::TextInputClientExt::delete_surrounding).
    pub accepted: bool,
    /// The length of the document before the edit.
    pub(crate) old_len: usize,
    pub text: Option<TextChange>,
    /// The text that is in the changed range after the edit.
    pub inserted: String,
    /// The selection after the edit.
    pub selection: Selection,
    /// The composition after the edit.
    pub composition: Option<Range<usize>>,
}

/// Where a document reports its changes: a function that hands them to the system.
///
/// A document reports every change, whoever made it: a replacement as
/// [`TextChanged`](TextInputUpdate::TextChanged), a moved caret as
/// [`SelectionChanged`](TextInputUpdate::SelectionChanged), and so on. The system recognises the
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
