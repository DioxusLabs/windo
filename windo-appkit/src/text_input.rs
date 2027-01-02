//! The [`TextInputClient`] of each window, as the view's `NSTextInputClient` methods use it.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use objc2_foundation::{NSNotFound, NSRange, NSUInteger};
use windo_core::application::ApplicationHandler;
use windo_core::text_input::text_input_client::{
    Edit, Movement, PendingUpdates, Point, Rect, Selection, TextAction, TextInputClientExt,
    TextInputTraits, Utf16Anchor, adjust_offset,
};
use windo_core::text_input::{TextInputClient, TextInputUpdate, with_text_input};
use windo_core::window::WindowId;

/// What `Window::text_input_changed` recorded. Shared with the window, which can be used from any
/// thread.
#[derive(Clone, Debug, Default)]
pub(crate) struct Reports(Arc<Mutex<State>>);

#[derive(Debug, Default)]
struct State {
    /// What the view has not been told yet.
    pending: PendingUpdates,
    anchor: Utf16Anchor,
}

impl Reports {
    pub(crate) fn new() -> Self {
        let this = Self::default();
        // Whether there is a document is not known yet.
        this.push(TextInputUpdate::Reset);
        this
    }

    pub(crate) fn push(&self, update: TextInputUpdate) {
        self.with(|state| {
            state.anchor.update(&update);
            state.pending.push(update);
        });
    }

    fn with<R>(&self, callback: impl FnOnce(&mut State) -> R) -> R {
        callback(&mut self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    fn take(&self) -> PendingUpdates {
        self.with(|state| state.pending.take())
    }

    fn generation(&self) -> u64 {
        self.with(|state| state.pending.generation())
    }

    fn revision(&self) -> u64 {
        self.with(|state| state.pending.revision())
    }

    /// Convert a byte offset in the document to UTF-16 code units.
    pub(crate) fn to_utf16(&self, client: &dyn TextInputClient, offset: usize) -> usize {
        self.convert(|anchor| anchor.to_utf16(client, offset))
    }

    /// Convert an offset in UTF-16 code units to bytes. One inside a surrogate pair is rounded
    /// down.
    pub(crate) fn to_utf8(&self, client: &dyn TextInputClient, offset: usize) -> usize {
        self.convert(|anchor| anchor.to_utf8(client, offset))
    }

    /// `convert` runs unlocked, since it calls the document.
    fn convert(&self, convert: impl FnOnce(&mut Utf16Anchor) -> usize) -> usize {
        let (mut anchor, revision) = self.with(|state| (state.anchor, state.pending.revision()));
        let offset = convert(&mut anchor);
        self.with(|state| {
            if state.pending.revision() == revision {
                state.anchor = anchor;
            }
        });
        offset
    }
}

type ApplyEdit = Box<dyn FnOnce(&mut dyn TextInputClient, &Reports) -> Edit>;

/// An edit that the input method makes.
pub(crate) struct InputMethodEdit {
    /// The edit is of a range that the input method gave, rather than of the composition or the
    /// selection.
    pub explicit_range: bool,
    /// The input method is composing text after it.
    pub composing: bool,
    pub apply: ApplyEdit,
}

/// What happened to a window's document, for the view to pass on to the input method.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TextInputChange {
    /// There is a document.
    pub active: bool,
    /// The application switched to another one, or to none, while the window kept its focus.
    pub switched: bool,
    /// What the input method takes for the state of the document is not: it was composing text
    /// that is not being composed any more, or an edit was not made as it asked.
    pub out_of_step: bool,
}

/// The text input of one window.
pub(crate) struct WindowTextInput {
    id: WindowId,
    reports: Reports,
    /// The input method is composing text, going by its edits.
    composing: Cell<bool>,
    /// An edit was not made as the input method asked.
    out_of_step: Cell<bool>,
    /// The revision of the text that the input method could last read.
    seen_revision: Cell<u64>,
    /// The generation that began when the window last gained or lost focus.
    focus_generation: Cell<Option<u64>>,
    /// The edits that the input method made while the application was busy, each with the
    /// generation of the document that it was for.
    queued: RefCell<Vec<(u64, InputMethodEdit)>>,
}

impl fmt::Debug for WindowTextInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WindowTextInput")
            .field("id", &self.id)
            .field("reports", &self.reports)
            .field("composing", &self.composing)
            .finish_non_exhaustive()
    }
}

impl WindowTextInput {
    pub(crate) fn new(id: WindowId, reports: Reports) -> Self {
        Self {
            id,
            reports,
            composing: Default::default(),
            out_of_step: Default::default(),
            seen_revision: Default::default(),
            focus_generation: Default::default(),
            queued: Default::default(),
        }
    }

    pub(crate) fn id(&self) -> WindowId {
        self.id
    }

    /// Whether the application still has the window.
    pub(crate) fn is_alive(&self) -> bool {
        Arc::strong_count(&self.reports.0) > 1
    }

    pub(crate) fn generation(&self) -> u64 {
        self.reports.generation()
    }

    pub(crate) fn composing(&self) -> bool {
        self.composing.get()
    }

    /// Run `callback` on the document. Returns `None` if there is none.
    pub(crate) fn with_client<R>(
        &self,
        app: &mut dyn ApplicationHandler,
        callback: impl FnOnce(&mut dyn TextInputClient, &Reports) -> R,
    ) -> Option<R> {
        let result = with_text_input(app, self.id, |client| callback(client, &self.reports));
        self.seen_revision.set(self.reports.revision());
        result
    }

    /// Let the input method edit the document. Returns whether that was done as it asked.
    pub(crate) fn edit(&self, app: &mut dyn ApplicationHandler, edit: InputMethodEdit) -> bool {
        self.composing.set(edit.composing);
        // Keep what the application reported apart from what the document reports of this edit.
        let mut updates = self.reports.take();
        let as_asked = self.with_client(app, |client, reports| {
            let asked = (edit.apply)(client, reports);
            let mut reported = reports.take();
            let as_asked = reported.acknowledge(&asked, client);
            updates.append(reported);
            as_asked
        });
        self.reports.with(|state| {
            updates.append(state.pending.take());
            state.pending = updates;
        });
        let as_asked = as_asked.unwrap_or(false);
        if !as_asked {
            self.out_of_step.set(true);
        }
        as_asked
    }

    /// Make an edit once the application's callback that is running returns.
    pub(crate) fn queue_edit(&self, edit: InputMethodEdit) {
        self.composing.set(edit.composing);
        self.queued.borrow_mut().push((self.reports.generation(), edit));
    }

    fn apply_queued(&self, app: &mut dyn ApplicationHandler) {
        // The ranges are of the text that the input method last saw, with the edits before it.
        let mut ranges_valid = self.seen_revision.get() == self.reports.revision();
        for (generation, edit) in self.queued.take() {
            let composing = edit.composing;
            let valid =
                generation == self.reports.generation() && (ranges_valid || !edit.explicit_range);
            if valid {
                ranges_valid &= self.edit(app, edit);
            } else {
                tracing::debug!("dropping an input method edit of a document that has changed");
                self.composing.set(composing);
                self.out_of_step.set(true);
                ranges_valid = false;
            }
        }
    }

    /// The window gained or lost focus, and with it perhaps the document in it. To be called
    /// before the application is told.
    pub(crate) fn focus_changed(&self, app: &mut dyn ApplicationHandler) {
        // The input method won't end it in this document any more.
        self.with_client(app, |client, _| client.finish_composition());
        self.reports.push(TextInputUpdate::Reset);
        self.focus_generation.set(Some(self.reports.generation()));
    }

    /// Find out what the application changed, at the end of one of its callbacks.
    pub(crate) fn poll(&self, app: &mut dyn ApplicationHandler) -> Option<TextInputChange> {
        self.apply_queued(app);

        let updates = self.reports.take();
        let mut out_of_step = self.out_of_step.take();
        if updates.is_empty() && !out_of_step {
            return None;
        }
        let composition = self.with_client(app, |client, _| client.composition());
        let active = composition.is_some();
        let composition = composition.flatten();
        if self.composing.get() && (updates.reset || composition.is_none()) {
            out_of_step = true;
        }
        if out_of_step {
            self.composing.set(false);
        }
        if composition.is_some() && (updates.reset || out_of_step) {
            // The input method does not go on with it, so what it enters next would replace it.
            self.with_client(app, |client, reports| {
                let asked = client.finish_composition();
                let mut reported = reports.take();
                // A failure needs no restart beyond the one that this is part of.
                let _ = reported.acknowledge(&asked, client);
                reports.with(|state| state.pending.append(reported));
            });
        }
        let by_focus = self.focus_generation.get() == Some(updates.generation());
        Some(TextInputChange { active, switched: updates.reset && !by_focus, out_of_step })
    }
}

/// What a command of `doCommandBySelector:` does to a document.
///
/// Commands that have no equivalent, such as the ones that only scroll, give `None`.
pub(crate) fn action_for_command(command: &str, traits: &TextInputTraits) -> Option<TextAction> {
    use Movement::*;

    if let Some(command) = command.strip_suffix("AndModifySelection:") {
        return movement_for_command(command).map(TextAction::Extend);
    }
    let command = command.strip_suffix(':')?;
    if let Some(movement) = movement_for_command(command) {
        return Some(TextAction::Move(movement));
    }
    Some(match command {
        "deleteBackward" | "deleteBackwardByDecomposingPreviousCharacter" => {
            TextAction::Delete(Backward)
        },
        "deleteForward" => TextAction::Delete(Forward),
        "deleteWordBackward" => TextAction::Delete(WordBackward),
        "deleteWordForward" => TextAction::Delete(WordForward),
        "deleteToBeginningOfLine" => TextAction::Delete(LineStart),
        "deleteToEndOfLine" => TextAction::Delete(LineEnd),
        "deleteToBeginningOfParagraph" => TextAction::Delete(ParagraphStart),
        "deleteToEndOfParagraph" => TextAction::Delete(ParagraphEnd),
        "insertNewline" | "insertLineBreak" | "insertParagraphSeparator" if !traits.multiline => {
            TextAction::Submit(traits.enter_key)
        },
        "insertNewline"
        | "insertLineBreak"
        | "insertParagraphSeparator"
        | "insertNewlineIgnoringFieldEditor" => TextAction::InsertLineBreak,
        "insertTab" | "insertTabIgnoringFieldEditor" => TextAction::InsertTab,
        "insertBacktab" => TextAction::InsertBacktab,
        "selectAll" => TextAction::SelectAll,
        "cancelOperation" => TextAction::Cancel,
        _ => return None,
    })
}

/// The movement of a `move` command, without `:` or `AndModifySelection:`.
fn movement_for_command(command: &str) -> Option<Movement> {
    Some(match command {
        "moveBackward" => Movement::Backward,
        "moveForward" => Movement::Forward,
        "moveLeft" => Movement::Left,
        "moveRight" => Movement::Right,
        "moveUp" => Movement::Up,
        "moveDown" => Movement::Down,
        "moveWordBackward" => Movement::WordBackward,
        "moveWordForward" => Movement::WordForward,
        "moveWordLeft" => Movement::WordLeft,
        "moveWordRight" => Movement::WordRight,
        "moveToBeginningOfLine" | "moveToLeftEndOfLine" => Movement::LineStart,
        "moveToEndOfLine" | "moveToRightEndOfLine" => Movement::LineEnd,
        "moveToBeginningOfParagraph" | "moveParagraphBackward" => Movement::ParagraphStart,
        "moveToEndOfParagraph" | "moveParagraphForward" => Movement::ParagraphEnd,
        "moveToBeginningOfDocument" => Movement::DocumentStart,
        "moveToEndOfDocument" => Movement::DocumentEnd,
        "pageUp" => Movement::PageUp,
        "pageDown" => Movement::PageDown,
        _ => return None,
    })
}

/// Convert a byte range of the document to UTF-16 code units.
pub(crate) fn utf16_range(
    client: &dyn TextInputClient,
    reports: &Reports,
    range: Range<usize>,
) -> NSRange {
    let location = reports.to_utf16(client, range.start);
    NSRange { location, length: client.utf16_len(range) }
}

/// Convert a UTF-16 range of the document to bytes. `None` for `{NSNotFound, 0}`.
///
/// A range that starts or ends inside a surrogate pair is widened to the whole character.
pub(crate) fn utf8_range(
    client: &dyn TextInputClient,
    reports: &Reports,
    range: NSRange,
) -> Option<Range<usize>> {
    if range.location == NSNotFound as NSUInteger {
        return None;
    }
    let start = reports.to_utf8(client, range.location);
    if range.length == 0 {
        return Some(start..start);
    }
    let end_utf16 = range.location.saturating_add(range.length).min(isize::MAX as usize);
    let mut end = reports.to_utf8(client, end_utf16);
    if reports.to_utf16(client, end) < end_utf16 {
        // Inside a surrogate pair, or already at the end of the document.
        end = client.offset_by_utf16(end, 2);
    }
    Some(start..end)
}

/// `insertText:replacementRange:`. Without a range, `text` replaces the composition or the
/// selection.
pub(crate) fn insert_text(
    client: &mut dyn TextInputClient,
    reports: &Reports,
    text: &str,
    replacement_range: NSRange,
) -> Edit {
    let Some(target) = utf8_range(client, reports, replacement_range) else {
        return client.commit_text(text);
    };
    let selection = client.selection();
    if selection.end() >= target.start && selection.start() <= target.end {
        return client.commit_in(target, text);
    }
    // Text elsewhere, such as a correction, leaves the caret where it is.
    let adjust = |offset| adjust_offset(offset, &target, text.len());
    let selection = Selection::new(adjust(selection.anchor), adjust(selection.focus))
        .with_affinity(selection.affinity);
    client.edit(target, text, selection, None)
}

/// `setMarkedText:selectedRange:replacementRange:`, with the selection in bytes of `text`. Without
/// a range, `text` replaces the composition or the selection.
pub(crate) fn set_marked_text(
    client: &mut dyn TextInputClient,
    reports: &Reports,
    text: &str,
    selection: Range<usize>,
    replacement_range: NSRange,
) -> Edit {
    let target = utf8_range(client, reports, replacement_range)
        .unwrap_or_else(|| client.replacement_range());
    client.compose_in(target, text, Some(selection))
}

/// The offset of the character at `point`, or of the one closest to it.
pub(crate) fn character_at(client: &mut dyn TextInputClient, point: Point) -> Option<usize> {
    let offset = client.hit_test(point)?.offset;
    // That is the closest gap between two characters, so the one before it can be the one that
    // is under the point.
    let before = client.text(offset.saturating_sub(4)..offset).chars().next_back();
    if let Some(before) = before {
        let start = offset - before.len_utf8();
        let rect = client.rect_for_range(start..offset);
        if rect.is_some_and(|r| (r.x0..r.x1).contains(&point.x) && (r.y0..r.y1).contains(&point.y))
        {
            return Some(start);
        }
    }
    Some(offset)
}

/// The rectangle of the first line of `range`, and the part of the range that is on it.
pub(crate) fn first_rect(
    client: &mut dyn TextInputClient,
    range: Range<usize>,
) -> Option<(Rect, Range<usize>)> {
    let caret = client.selection().focus_caret();
    if range == (caret.offset..caret.offset) {
        return client.caret_rect(caret).map(|rect| (rect, range));
    }
    let mut rects = Vec::new();
    client.rects_for_range(range, &mut |rect| rects.push((rect.rect, rect.range)));
    join_first_line(rects)
}

/// Join the rectangles that are on the line of the first one. There are several where the text
/// changes direction, and the caret can be at any of them.
fn join_first_line(
    rects: impl IntoIterator<Item = (Rect, Range<usize>)>,
) -> Option<(Rect, Range<usize>)> {
    let mut rects = rects.into_iter();
    let (mut line, mut range) = rects.next()?;
    let (y0, y1) = (line.y0, line.y1);
    for (rect, part) in rects.take_while(|(r, _)| (y0..y1).contains(&((r.y0 + r.y1) / 2.0))) {
        line = Rect {
            x0: line.x0.min(rect.x0),
            y0: line.y0.min(rect.y0),
            x1: line.x1.max(rect.x1),
            y1: line.y1.max(rect.y1),
        };
        range = range.start.min(part.start)..range.end.max(part.end);
    }
    Some((line, range))
}

#[cfg(test)]
mod tests {
    use windo_core::event::{StartCause, WindowEvent};
    use windo_core::event_loop::ActiveEventLoop;
    use windo_core::text_input::UpdateSink;
    use windo_core::text_input::text_input_client::{EnterKeyType, SimpleDocument};

    use super::*;

    const NOT_FOUND: NSRange = NSRange { location: NSNotFound as NSUInteger, length: 0 };

    struct App(Option<SimpleDocument>);

    impl ApplicationHandler for App {
        fn new_events(&mut self, _: &dyn ActiveEventLoop, _: StartCause) {}

        fn can_create_surfaces(&mut self, _: &dyn ActiveEventLoop) {}

        fn window_event(&mut self, _: &dyn ActiveEventLoop, _: WindowId, _: WindowEvent) {}

        fn text_input(&mut self, _: WindowId, f: &mut dyn FnMut(&mut dyn TextInputClient)) {
            if let Some(document) = &mut self.0 {
                f(document);
            }
        }
    }

    fn setup(text: &str) -> (App, WindowTextInput, Reports) {
        let reports = Reports::new();
        let mut document = SimpleDocument::new(text);
        document.set_update_sink(UpdateSink::new({
            let reports = reports.clone();
            move |update| reports.push(update)
        }));
        let mut app = App(Some(document));
        let input = WindowTextInput::new(WindowId::from_raw(1), reports.clone());
        let change = input.poll(&mut app).unwrap();
        assert!(change.active && change.switched && !change.out_of_step);
        assert!(input.poll(&mut app).is_none());
        (app, input, reports)
    }

    fn mark(text: &'static str) -> InputMethodEdit {
        InputMethodEdit {
            explicit_range: false,
            composing: true,
            apply: Box::new(move |client, reports| {
                set_marked_text(client, reports, text, text.len()..text.len(), NOT_FOUND)
            }),
        }
    }

    fn insert(text: &'static str, range: NSRange) -> InputMethodEdit {
        InputMethodEdit {
            explicit_range: range != NOT_FOUND,
            composing: false,
            apply: Box::new(move |client, reports| insert_text(client, reports, text, range)),
        }
    }

    const fn range(location: usize, length: usize) -> NSRange {
        NSRange { location, length }
    }

    fn text(app: &App) -> &str {
        app.0.as_ref().unwrap().as_str()
    }

    #[test]
    fn own_edits_are_not_reported_back() {
        let (mut app, input, _reports) = setup("👋");
        assert!(input.edit(&mut app, mark("か")));
        assert!(input.composing());
        assert!(input.poll(&mut app).is_none());
        let marked = input.with_client(&mut app, |client, reports| {
            utf16_range(client, reports, client.composition().unwrap())
        });
        assert_eq!(marked, Some(range(2, 1)));
    }

    #[test]
    fn application_ends_a_composition() {
        let (mut app, input, _reports) = setup("");
        input.edit(&mut app, mark("か"));
        app.0.as_mut().unwrap().finish_composition();
        let change = input.poll(&mut app).unwrap();
        assert!(change.active && !change.switched && change.out_of_step);
        assert!(!input.composing());
    }

    #[test]
    fn refused_edits_restart_the_input_method() {
        for edit in [mark("か"), insert("x", NOT_FOUND)] {
            let (mut app, input, _reports) = setup("a");
            app.0.as_mut().unwrap().traits.read_only = true;
            assert!(!input.edit(&mut app, edit));
            assert!(input.poll(&mut app).unwrap().out_of_step);
            assert!(!input.composing());
            assert!(input.poll(&mut app).is_none());
            assert_eq!(text(&app), "a");
        }
    }

    #[test]
    fn a_refused_edit_ends_the_composition() {
        let (mut app, input, _reports) = setup("");
        input.edit(&mut app, mark("か"));
        app.0.as_mut().unwrap().traits.read_only = true;
        assert!(!input.edit(&mut app, mark("かき")));
        assert!(input.poll(&mut app).unwrap().out_of_step);
        assert_eq!(app.0.as_ref().unwrap().composition(), None);
        assert_eq!(text(&app), "か");
        assert!(input.poll(&mut app).is_none());
    }

    #[test]
    fn edits_made_while_busy_are_applied_later() {
        let (mut app, input, _reports) = setup("");
        input.queue_edit(mark("か"));
        input.queue_edit(insert("蚊", NOT_FOUND));
        // As the Korean input method composes: the range is of the text with the edit before it.
        input.queue_edit(insert("ㅎ", NOT_FOUND));
        input.queue_edit(insert("하", range(1, 1)));
        assert!(input.poll(&mut app).is_none());
        assert_eq!(text(&app), "蚊하");
    }

    #[test]
    fn edits_made_while_busy_of_a_range_need_the_same_text() {
        let (mut app, input, _reports) = setup("abc");
        // The application changes the text in the callback during which the edits come.
        app.0.as_mut().unwrap().replace(0..0, "__");
        input.queue_edit(insert("X", range(1, 1)));
        input.queue_edit(insert("y", NOT_FOUND));
        assert!(input.poll(&mut app).unwrap().out_of_step);
        assert_eq!(text(&app), "__abcy");
    }

    #[test]
    fn edits_made_while_busy_do_not_reach_another_document() {
        let (mut app, input, reports) = setup("");
        input.queue_edit(mark("か"));
        reports.push(TextInputUpdate::Reset);
        input.queue_edit(insert("b", NOT_FOUND));
        let change = input.poll(&mut app).unwrap();
        assert!(change.switched && change.out_of_step);
        assert_eq!(text(&app), "b");
    }

    #[test]
    fn a_composition_ends_with_window_focus() {
        let (mut app, input, _reports) = setup("");
        input.edit(&mut app, mark("か"));
        input.focus_changed(&mut app);
        assert_eq!(app.0.as_ref().unwrap().composition(), None);
        let document = app.0.take();
        let change = input.poll(&mut app).unwrap();
        assert!(!change.active && !change.switched && change.out_of_step);

        input.focus_changed(&mut app);
        app.0 = document;
        let change = input.poll(&mut app).unwrap();
        assert!(change.active && !change.switched && !change.out_of_step);
        assert_eq!(text(&app), "か");
    }

    #[test]
    fn switching_documents_as_the_window_gets_focus() {
        let (mut app, input, reports) = setup("");
        input.focus_changed(&mut app);
        reports.push(TextInputUpdate::Reset);
        assert!(input.poll(&mut app).unwrap().switched);
    }

    #[test]
    fn first_line_of_mixed_directions() {
        let rect = |x0, x1, y0| Rect { x0, y0, x1, y1: y0 + 20.0 };
        let rects =
            [(rect(0., 34., 0.), 0..4), (rect(50., 60., 0.), 4..6), (rect(0., 9., 20.), 6..8)];
        assert_eq!(join_first_line(rects), Some((rect(0., 60., 0.), 0..6)));
        assert_eq!(join_first_line([]), None);
    }

    #[test]
    fn explicit_replacement_ranges() {
        let run = |caret, location, length, marked| {
            let mut document = SimpleDocument::new("0123456789");
            document.set_selection(Selection::caret(caret));
            let range = NSRange { location, length };
            let reports = Reports::default();
            if marked {
                set_marked_text(&mut document, &reports, "ab", 2..2, range);
            } else {
                insert_text(&mut document, &reports, "ab", range);
            }
            (document.as_str().to_owned(), document.selection().range(), document.composition())
        };
        // What `NSTextView` does. An empty range is a place to insert at, not "no range".
        assert_eq!(run(10, 3, 0, true), ("012ab3456789".into(), 5..5, Some(3..5)));
        assert_eq!(run(10, 3, 0, false), ("012ab3456789".into(), 12..12, None));
        assert_eq!(run(10, 3, 2, false), ("012ab56789".into(), 10..10, None));
        assert_eq!(run(5, 3, 2, false), ("012ab56789".into(), 5..5, None));
        assert_eq!(run(3, 3, 0, false), ("012ab3456789".into(), 5..5, None));
    }

    #[test]
    fn ranges_that_split_a_surrogate_pair() {
        let document = SimpleDocument::new("x👋ab");
        let range = |location, length| {
            utf8_range(&document, &Reports::default(), NSRange { location, length })
        };
        assert_eq!(range(0, 2), Some(0..5));
        assert_eq!(range(2, 2), Some(1..6));
        assert_eq!(range(2, 0), Some(1..1));
        assert_eq!(range(3, 99), Some(5..7));
        assert_eq!(range(NSNotFound as NSUInteger, 0), None);
    }

    #[test]
    fn commands() {
        let mut traits = TextInputTraits::default();
        traits.enter_key = EnterKeyType::Search;
        let action = |command| action_for_command(command, &traits);
        assert_eq!(
            action("moveWordLeftAndModifySelection:"),
            Some(TextAction::Extend(Movement::WordLeft))
        );
        assert_eq!(
            action("moveToBeginningOfParagraph:"),
            Some(TextAction::Move(Movement::ParagraphStart))
        );
        assert_eq!(action("insertNewline:"), Some(TextAction::Submit(EnterKeyType::Search)));
        assert_eq!(action("noop:"), None);
        traits.multiline = true;
        assert_eq!(
            action_for_command("insertNewline:", &traits),
            Some(TextAction::InsertLineBreak)
        );
    }
}
