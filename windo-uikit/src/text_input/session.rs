//! The application's [`TextInputClient`] for a window: what it reported, and the edits that the
//! system makes in it.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::sync::{Arc, Mutex};

use windo_core::application::ApplicationHandler;
use windo_core::text_input::text_input_client::{
    Edit, PendingUpdates, Selection, TextChange, TextInputClientExt, TextInputTraits, Utf16Anchor,
};
use windo_core::text_input::{TextInputClient, TextInputUpdate, with_text_input};
use windo_core::window::WindowId;

/// What the application asked of a window's text input. Shared with the window, which can be used
/// from any thread.
#[derive(Clone, Debug, Default)]
pub(crate) struct Reports(Arc<Mutex<State>>);

#[derive(Debug, Default)]
struct State {
    /// What the system has not been told yet.
    pending: PendingUpdates,
    anchor: Utf16Anchor,
    /// The last of `show_keyboard` (`true`) and `hide_keyboard` (`false`).
    keyboard: Option<bool>,
}

impl Reports {
    fn new() -> Self {
        let this = Self::default();
        // Whether there is a document is not known yet.
        this.push(TextInputUpdate::Reset);
        this
    }

    pub(crate) fn push(&self, update: TextInputUpdate) {
        self.with(|state| {
            if update == TextInputUpdate::Reset {
                // That was for the document before.
                state.keyboard = None;
            }
            state.anchor.update(&update);
            state.pending.push(update);
        });
    }

    pub(crate) fn set_keyboard(&self, show: bool) {
        self.with(|state| state.keyboard = Some(show));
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

    pub(super) fn revision(&self) -> u64 {
        self.with(|state| state.pending.revision())
    }

    /// Convert a byte offset in the document to UTF-16 code units.
    pub(super) fn to_utf16(&self, client: &dyn TextInputClient, offset: usize) -> usize {
        // UIKit measures from the start a lot, which is no reason to forget where the caret is.
        if offset == 0 { 0 } else { self.convert(|anchor| anchor.to_utf16(client, offset)) }
    }

    /// Convert an offset in UTF-16 code units to bytes. One inside a surrogate pair is rounded
    /// down.
    pub(super) fn to_utf8(&self, client: &dyn TextInputClient, offset: usize) -> usize {
        if offset == 0 { 0 } else { self.convert(|anchor| anchor.to_utf8(client, offset)) }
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

/// What a [`SystemEdit`] did, so that the document's reports of just that are recognised.
pub(super) enum Done {
    Nothing,
    Edit(Edit),
    /// The selection was set to these offsets.
    Selected {
        anchor: usize,
        focus: usize,
    },
    /// The document performed a [`TextAction`](windo_core::text_input::text_input_client::TextAction).
    Action {
        handled: bool,
        old_len: usize,
        old_selection: Selection,
        /// How many bytes the action inserts; without any it deletes.
        inserted: usize,
    },
}

type ApplyEdit = Box<dyn FnOnce(&mut dyn TextInputClient) -> Done>;

/// A change that the system makes to the document.
pub(super) struct SystemEdit {
    /// The [revision](PendingUpdates::revision) of the text that the edit has offsets in, if it
    /// is not of the composition or the selection.
    pub revision: Option<u64>,
    /// Whether the system is composing text after it, if that changes.
    pub composing: Option<bool>,
    pub apply: ApplyEdit,
}

/// What became of a [`SystemEdit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Applied,
    /// The document does not perform the action.
    Unhandled,
    /// The document was not changed as asked. The system is told at the next poll.
    Refused,
}

/// What happened to a window's text input, for its view to act on.
#[derive(Clone, Debug, Default)]
pub(crate) struct TextInputChange {
    /// There is a document.
    pub active: bool,
    /// The document's traits, if they have to be read again.
    pub traits: Option<TextInputTraits>,
    /// There is another document than before.
    pub switched: bool,
    /// The text or the composition is not what the system takes it for.
    pub text: bool,
    /// The application changed the selection or the layout.
    pub selection: bool,
    /// Show (`true`) or hide (`false`) the on-screen keyboard.
    pub keyboard: Option<bool>,
}

/// The text input of one window.
pub(crate) struct WindowTextInput {
    id: WindowId,
    reports: Reports,
    /// The system is composing text, going by its edits.
    composing: Cell<bool>,
    /// An edit was not made as the system asked.
    out_of_step: Cell<bool>,
    /// The revision of the text when it last changed other than by an edit of the system. Older
    /// offsets are of other text.
    foreign_revision: Cell<u64>,
    /// The view could not take the text input when there was a document.
    retry: Cell<bool>,
    /// The edits that the system made while the application was busy, each with the generation of
    /// the document that it was for.
    queued: RefCell<Vec<(u64, SystemEdit)>>,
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
    pub(crate) fn new(id: WindowId) -> Self {
        Self {
            id,
            reports: Reports::new(),
            composing: Default::default(),
            out_of_step: Default::default(),
            foreign_revision: Default::default(),
            retry: Default::default(),
            queued: Default::default(),
        }
    }

    pub(crate) fn reports(&self) -> &Reports {
        &self.reports
    }

    /// Report the document as a new one again at the next poll.
    pub(crate) fn retry(&self) {
        self.retry.set(true);
    }

    /// Run `callback` on the document. Returns `None` if there is none.
    pub(super) fn with_client<R>(
        &self,
        app: &mut dyn ApplicationHandler,
        callback: impl FnOnce(&mut dyn TextInputClient) -> R,
    ) -> Option<R> {
        with_text_input(app, self.id, callback)
    }

    /// Let the system edit the document.
    pub(super) fn edit(&self, app: &mut dyn ApplicationHandler, edit: SystemEdit) -> Outcome {
        // Keep what the application reported apart from what the document reports of this edit.
        let mut updates = self.reports.take();
        if updates.reset || updates.text.is_some() {
            self.foreign_revision.set(self.reports.revision());
        }
        if let Some(composing) = edit.composing {
            self.composing.set(composing);
        }
        let outcome = if edit.revision.is_some_and(|of| of < self.foreign_revision.get()) {
            tracing::debug!("dropping an edit of text that has changed");
            Outcome::Refused
        } else {
            self.with_client(app, |client| {
                let done = (edit.apply)(client);
                let mut reported = self.reports.take();
                let outcome = acknowledge(&done, &mut reported, client);
                if reported.reset || reported.text.is_some() {
                    self.foreign_revision.set(self.reports.revision());
                }
                updates.append(reported);
                outcome
            })
            .unwrap_or(Outcome::Refused)
        };
        self.reports.with(|state| {
            updates.append(state.pending.take());
            state.pending = updates;
        });
        if outcome == Outcome::Refused {
            self.out_of_step.set(true);
        }
        outcome
    }

    /// The application switched to another document and the system has not been told yet, so it
    /// means the one before.
    pub(super) fn switching(&self) -> bool {
        self.reports.with(|state| state.pending.reset)
    }

    /// Refuse an edit that the system made in another document than the one there is now.
    pub(super) fn refuse(&self) -> Outcome {
        tracing::debug!("dropping an edit of another document");
        self.out_of_step.set(true);
        Outcome::Refused
    }

    /// Make an edit once the application's callback that is running returns.
    pub(super) fn queue_edit(&self, edit: SystemEdit) {
        if let Some(composing) = edit.composing {
            self.composing.set(composing);
        }
        self.queued.borrow_mut().push((self.reports.generation(), edit));
    }

    fn apply_queued(&self, app: &mut dyn ApplicationHandler) {
        for (generation, edit) in self.queued.take() {
            let refused = if generation == self.reports.generation() {
                self.edit(app, edit) == Outcome::Refused
            } else {
                self.refuse() == Outcome::Refused
            };
            if refused {
                // The ranges of the edits after it count on it.
                self.foreign_revision.set(self.reports.revision() + 1);
            }
        }
        let revision = self.reports.revision();
        self.foreign_revision.set(self.foreign_revision.get().min(revision));
    }

    /// The window gained or lost focus, and with it perhaps the document in it. To be called
    /// before the application is told.
    pub(crate) fn focus_changed(&self, app: &mut dyn ApplicationHandler) {
        // The system won't end it in this document any more.
        self.with_client(app, |client| client.finish_composition());
        self.reports.push(TextInputUpdate::Reset);
    }

    /// Find out what the application changed, at the end of one of its callbacks.
    pub(crate) fn poll(&self, app: &mut dyn ApplicationHandler) -> Option<TextInputChange> {
        self.apply_queued(app);

        let (updates, keyboard) =
            self.reports.with(|state| (state.pending.take(), state.keyboard.take()));
        let mut out_of_step = self.out_of_step.take();
        let switched = updates.reset | self.retry.take();
        if updates.is_empty() && keyboard.is_none() && !out_of_step && !switched {
            return None;
        }
        if updates.reset || updates.text.is_some() {
            self.foreign_revision.set(self.reports.revision());
        }

        let read = self.with_client(app, |client| {
            ((switched || updates.traits).then(|| client.traits()), client.composition())
        });
        let Some((traits, composition)) = read else {
            self.composing.set(false);
            return Some(TextInputChange::default());
        };
        out_of_step |= self.composing.get() && (switched || composition.is_none());
        if out_of_step || switched {
            self.composing.set(false);
            if composition.is_some() {
                // The system does not go on with it, so what it enters next would replace it.
                self.with_client(app, |client| {
                    let done = Done::Edit(client.finish_composition());
                    let mut reported = self.reports.take();
                    // A failure needs no restart beyond the one that this is part of.
                    let _ = acknowledge(&done, &mut reported, client);
                    self.reports.with(|state| state.pending.append(reported));
                });
            }
        }
        Some(TextInputChange {
            active: true,
            traits,
            switched,
            text: out_of_step || updates.text.is_some() || updates.composition,
            selection: updates.selection || updates.layout,
            // Another document brings back a keyboard that was dismissed in the one before.
            keyboard: keyboard.or(updates.reset.then_some(true)),
        })
    }
}

/// Drop the reports that `done` accounts for.
fn acknowledge(
    done: &Done,
    reported: &mut PendingUpdates,
    client: &dyn TextInputClient,
) -> Outcome {
    match done {
        Done::Nothing => Outcome::Applied,
        Done::Edit(edit) if reported.acknowledge(edit, client) => Outcome::Applied,
        Done::Edit(_) => Outcome::Refused,
        Done::Selected { anchor, focus } => {
            let selection = client.selection();
            reported.selection &= (selection.anchor, selection.focus) != (*anchor, *focus);
            Outcome::Applied
        },
        Done::Action { handled: false, .. } => Outcome::Unhandled,
        Done::Action { old_len, old_selection, inserted, .. } => {
            if let Some(TextChange::Replaced { range, new_len, .. }) = &reported.text {
                let old = old_selection.range();
                // What a deletion at a caret removes is up to the document.
                let (len, caret) = if *inserted == 0 && old.is_empty() {
                    let removed = range.len().saturating_sub(*new_len);
                    (old_len.checked_sub(removed), old.start.checked_sub(removed))
                } else {
                    (Some(old_len - old.len() + inserted), Some(old.start + inserted))
                };
                let selection = client.selection();
                if new_len <= inserted
                    && len == Some(client.len())
                    && caret == Some(selection.anchor)
                    && selection.is_collapsed()
                {
                    reported.text = None;
                    reported.selection = false;
                }
            }
            Outcome::Applied
        },
    }
}

#[cfg(test)]
mod tests {
    use windo_core::event::{StartCause, WindowEvent};
    use windo_core::event_loop::ActiveEventLoop;
    use windo_core::text_input::UpdateSink;
    use windo_core::text_input::text_input_client::{Movement, SimpleDocument, TextAction};

    use super::*;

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

    impl App {
        fn document(&mut self) -> &mut SimpleDocument {
            self.0.as_mut().unwrap()
        }

        /// Move focus to a field with `text`, as an application does.
        fn switch(&mut self, input: &WindowTextInput, text: &str) {
            let reports = input.reports().clone();
            let mut document = SimpleDocument::new(text);
            document.set_update_sink(UpdateSink::new(move |update| reports.push(update)));
            self.0 = Some(document);
            input.reports().push(TextInputUpdate::Reset);
        }
    }

    fn setup(text: &str) -> (App, WindowTextInput) {
        let input = WindowTextInput::new(WindowId::from_raw(1));
        let mut app = App(None);
        app.switch(&input, text);
        let change = input.poll(&mut app).unwrap();
        assert!(change.active && change.switched && change.traits.is_some() && !change.text);
        assert!(input.poll(&mut app).is_none());
        (app, input)
    }

    fn mark(text: &'static str) -> SystemEdit {
        SystemEdit {
            revision: None,
            composing: Some(true),
            apply: Box::new(move |doc| Done::Edit(doc.set_composing_text(text, None))),
        }
    }

    fn insert(text: &'static str) -> SystemEdit {
        SystemEdit {
            revision: None,
            composing: Some(false),
            apply: Box::new(move |doc| Done::Edit(doc.commit_text(text))),
        }
    }

    /// Replace the first byte, going by the text of `revision`.
    fn replace(revision: u64, text: &'static str) -> SystemEdit {
        SystemEdit {
            revision: Some(revision),
            composing: None,
            apply: Box::new(move |doc| {
                let end = Selection::caret(doc.len() - 1 + text.len());
                Done::Edit(doc.edit(0..1, text, end, None))
            }),
        }
    }

    fn action(action: TextAction, inserted: usize) -> SystemEdit {
        SystemEdit {
            revision: None,
            composing: None,
            apply: Box::new(move |doc| {
                let (old_len, old_selection) = (doc.len(), doc.selection());
                let handled = doc.perform_action(action);
                Done::Action { handled, old_len, old_selection, inserted }
            }),
        }
    }

    #[test]
    fn own_edits_are_not_reported_back() {
        let (mut app, input) = setup("a👋");
        app.document().traits.multiline = true;
        let revision = input.reports().revision();
        for edit in [
            mark("か"),
            insert("蚊"),
            action(TextAction::Delete(Movement::Backward), 0),
            action(TextAction::InsertLineBreak, 1),
            action(TextAction::Delete(Movement::Backward), 0),
            // The text before the edits above is what the range is of.
            replace(revision, "b"),
        ] {
            assert_eq!(input.edit(&mut app, edit), Outcome::Applied);
            assert!(input.poll(&mut app).is_none());
        }
        assert_eq!(app.document().as_str(), "b👋");

        app.document().set_selection(Selection::new(0, 1));
        assert!(input.poll(&mut app).unwrap().selection);
        input.edit(&mut app, action(TextAction::Delete(Movement::Backward), 0));
        assert!(input.poll(&mut app).is_none());
    }

    #[test]
    fn refused_edits_are_told() {
        for edit in [mark("か"), insert("x")] {
            let (mut app, input) = setup("a");
            app.document().traits.read_only = true;
            assert_eq!(input.edit(&mut app, edit), Outcome::Refused);
            let change = input.poll(&mut app).unwrap();
            assert!(change.text && !change.switched);
            assert!(input.poll(&mut app).is_none());
        }
    }

    #[test]
    fn the_application_ends_a_composition() {
        let (mut app, input) = setup("");
        input.edit(&mut app, mark("か"));
        app.document().finish_composition();
        assert!(input.poll(&mut app).unwrap().text);
        assert!(input.poll(&mut app).is_none());
    }

    #[test]
    fn edits_of_text_that_the_application_changed() {
        let (mut app, input) = setup("abc");
        let revision = input.reports().revision();
        app.document().replace(0..0, "__");
        assert_eq!(input.edit(&mut app, replace(revision, "X")), Outcome::Refused);
        assert!(input.poll(&mut app).unwrap().text);
        assert_eq!(input.edit(&mut app, replace(revision, "X")), Outcome::Refused);
        let revision = input.reports().revision();
        assert_eq!(input.edit(&mut app, replace(revision, "X")), Outcome::Applied);
        assert_eq!(app.document().as_str(), "X_abc");
    }

    #[test]
    fn edits_made_while_busy() {
        let (mut app, input) = setup("abc");
        let revision = input.reports().revision();
        input.queue_edit(mark("か"));
        input.queue_edit(insert("蚊"));
        input.queue_edit(replace(revision, "X"));
        assert!(input.poll(&mut app).is_none());
        assert_eq!(app.document().as_str(), "Xbc蚊");

        // The second range counts on the edit before it.
        let revision = input.reports().revision();
        app.document().replace(0..0, "__");
        input.queue_edit(replace(revision, "Y"));
        input.queue_edit(replace(revision, "Z"));
        input.queue_edit(insert("!"));
        assert!(input.poll(&mut app).unwrap().text);
        assert_eq!(app.document().as_str(), "__Xbc蚊!");
        let revision = input.reports().revision();
        assert_eq!(input.edit(&mut app, replace(revision, "")), Outcome::Applied);
    }

    #[test]
    fn edits_do_not_reach_another_document() {
        let (mut app, input) = setup("a");
        let revision = input.reports().revision();
        input.edit(&mut app, mark("か"));
        input.queue_edit(mark("かき"));
        app.switch(&input, "b");
        assert!(input.switching());
        let change = input.poll(&mut app).unwrap();
        assert!(change.switched && change.text && change.traits.is_some());
        assert!(!input.switching());
        assert_eq!(input.edit(&mut app, replace(revision, "X")), Outcome::Refused);
        assert_eq!(app.document().as_str(), "b");
    }

    #[test]
    fn a_composition_ends_with_window_focus() {
        let (mut app, input) = setup("");
        input.edit(&mut app, mark("か"));
        input.focus_changed(&mut app);
        assert_eq!(app.document().composition(), None);
        let document = app.0.take();
        assert!(!input.poll(&mut app).unwrap().active);
        input.focus_changed(&mut app);
        app.0 = document;
        let change = input.poll(&mut app).unwrap();
        assert!(change.active && !change.text);
        assert_eq!(app.document().as_str(), "か");
    }

    #[test]
    fn another_document_shows_the_keyboard() {
        let (mut app, input) = setup("");
        input.reports().set_keyboard(false);
        assert_eq!(input.poll(&mut app).unwrap().keyboard, Some(false));
        input.reports().set_keyboard(false);
        app.switch(&input, "");
        assert_eq!(input.poll(&mut app).unwrap().keyboard, Some(true));
        app.switch(&input, "");
        input.reports().set_keyboard(false);
        assert_eq!(input.poll(&mut app).unwrap().keyboard, Some(false));
    }
}
