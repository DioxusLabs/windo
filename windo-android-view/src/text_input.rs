//! Android's `InputConnection`, working on the application's `TextInputClient`.
//!
//! The input method reads and edits the document of `ApplicationHandler::text_input()`, with
//! offsets in UTF-16 code units. What is reported through `Window::text_input_changed()` is turned
//! into `InputMethodManager.updateSelection()` and `restartInput()` calls.

use std::borrow::Cow;
use std::sync::Arc;

use android_view::jni::Env;
use android_view::jni::sys::jint;
use android_view::{
    CallbackCtx, EditorInfo, IME_FLAG_NO_ENTER_ACTION, IME_FLAG_NO_FULLSCREEN,
    INPUT_TYPE_CLASS_DATETIME, INPUT_TYPE_CLASS_NUMBER, INPUT_TYPE_CLASS_PHONE,
    INPUT_TYPE_CLASS_TEXT, INPUT_TYPE_DATETIME_VARIATION_DATE, INPUT_TYPE_DATETIME_VARIATION_TIME,
    INPUT_TYPE_NULL, INPUT_TYPE_NUMBER_FLAG_DECIMAL, INPUT_TYPE_NUMBER_FLAG_SIGNED,
    INPUT_TYPE_NUMBER_VARIATION_PASSWORD, INPUT_TYPE_TEXT_FLAG_AUTO_CORRECT,
    INPUT_TYPE_TEXT_FLAG_CAP_CHARACTERS, INPUT_TYPE_TEXT_FLAG_CAP_SENTENCES,
    INPUT_TYPE_TEXT_FLAG_CAP_WORDS, INPUT_TYPE_TEXT_FLAG_MULTI_LINE,
    INPUT_TYPE_TEXT_FLAG_NO_SUGGESTIONS, INPUT_TYPE_TEXT_VARIATION_EMAIL_ADDRESS,
    INPUT_TYPE_TEXT_VARIATION_PASSWORD, INPUT_TYPE_TEXT_VARIATION_URI,
    INPUT_TYPE_TEXT_VARIATION_VISIBLE_PASSWORD, RustView,
};
use windo_core::application::ApplicationHandler;
use windo_core::text_input::text_input_client::{
    AutoCapitalize, Edit, EnterKeyType, PendingUpdates, Purpose, Selection, TextAction, TextChange,
    TextInputClientExt, TextInputTraits, Utf16Anchor,
};
use windo_core::text_input::{TextInputClient, TextInputUpdate, with_text_input};

use crate::window::Shared;

// `EditorInfo.IME_ACTION_*`
const IME_MASK_ACTION: u32 = 0xff;
const IME_ACTION_UNSPECIFIED: u32 = 0;
const IME_ACTION_NONE: u32 = 1;
const IME_ACTION_GO: u32 = 2;
const IME_ACTION_SEARCH: u32 = 3;
const IME_ACTION_SEND: u32 = 4;
const IME_ACTION_NEXT: u32 = 5;
const IME_ACTION_DONE: u32 = 6;
const IME_ACTION_PREVIOUS: u32 = 7;

// `android.R.id.*`, for `performContextMenuAction`.
const ID_SELECT_ALL: jint = 0x0102001f;
const ID_CUT: jint = 0x01020020;
const ID_COPY: jint = 0x01020021;
const ID_PASTE: jint = 0x01020022;
const ID_UNDO: jint = 0x01020032;
const ID_REDO: jint = 0x01020033;

/// How much text before the caret `TextUtils.getCapsMode` is given, in UTF-16 code units.
const CAPS_MODE_CONTEXT: usize = 128;

/// What `Window::text_input_changed` was told.
#[derive(Debug, Default)]
pub(crate) struct Reports {
    /// What the input method has not been told yet.
    pub(crate) pending: PendingUpdates,
    anchor: Utf16Anchor,
}

impl Reports {
    pub(crate) fn new() -> Self {
        let mut this = Self::default();
        // Whether there is a document is not known yet.
        this.push(TextInputUpdate::Reset);
        this
    }

    pub(crate) fn push(&mut self, update: TextInputUpdate) {
        self.anchor.update(&update);
        self.pending.push(update);
    }
}

/// The selection and composition as `InputMethodManager.updateSelection` takes them: UTF-16
/// offsets, with `-1` for "no composition".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reported {
    selection: (jint, jint),
    composition: (jint, jint),
}

/// What the input method has to be told after an event loop iteration.
#[derive(Debug, Default)]
pub(crate) struct Change {
    /// The input connection is stale: `restartInput`.
    restart: bool,
    /// `Some(true)`: show the soft keyboard. `Some(false)`: hide it.
    soft_input: Option<bool>,
    /// `updateSelection`.
    selection: Option<Reported>,
}

impl Change {
    /// Shows the soft keyboard.
    pub(crate) fn show(&mut self) {
        self.soft_input = Some(true);
    }

    /// Hides the soft keyboard. The view keeps serving the input method.
    pub(crate) fn hide(&mut self) {
        self.soft_input = Some(false);
    }

    pub(crate) fn shows(&self) -> bool {
        self.soft_input == Some(true)
    }

    /// Makes the `InputMethodManager` calls after the current callback has released the peer,
    /// because they can call back into the view synchronously.
    pub(crate) fn apply(self, ctx: &mut CallbackCtx) {
        let Self { restart, soft_input, selection } = self;
        if !restart && soft_input.is_none() && selection.is_none() {
            return;
        }
        tracing::debug!(restart, ?soft_input, ?selection, "notifying the input method");
        ctx.push_dynamic_deferred_callback(move |env: &mut Env<'_>, view: &RustView<'_>| {
            let imm = view.input_method_manager(env).unwrap();
            if restart {
                imm.restart_input(env, view).unwrap();
            }
            if let Some(Reported { selection, composition }) = selection {
                imm.update_selection(
                    env,
                    view,
                    selection.0,
                    selection.1,
                    composition.0,
                    composition.1,
                )
                .unwrap();
            }
            match soft_input {
                Some(true) => {
                    imm.show_soft_input(env, view, 0).unwrap();
                },
                Some(false) => {
                    let window_token = view.as_view().get_window_token(env).unwrap();
                    imm.hide_soft_input_from_window(env, &window_token, 0).unwrap();
                },
                None => {},
            }
        });
    }
}

/// The backend's record of what the input method knows about the document.
#[derive(Debug)]
pub(crate) struct TextInput {
    /// The window's state, which holds the application's reports.
    shared: Arc<Shared>,
    /// What the input method was last told; `None` while there is no document.
    reported: Option<Reported>,
    /// The depth of the input method's `beginBatchEdit` calls.
    ///
    /// The document is not told of them: it is only borrowed for one call at a time, and when
    /// another one gets focus before the batch ends, it can't be told of the end.
    batch_depth: u32,
    /// Input connections that were created and not closed yet.
    connections: u32,
    /// The generation of the document that the newest input connection is for.
    connection: Option<u64>,
    /// The input method edited the document since it was last told of the selection.
    edited: bool,
    /// The input method has to read the text again, which `updateSelection` only makes it do if
    /// the selection or the composition is a different one.
    outdated: bool,
    /// An edit was not made as the input method asked.
    out_of_step: bool,
}

impl TextInput {
    pub(crate) fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            reported: None,
            batch_depth: 0,
            connections: 0,
            connection: None,
            edited: false,
            outdated: false,
            out_of_step: false,
        }
    }

    fn reports<R>(&self, f: impl FnOnce(&mut Reports) -> R) -> R {
        f(&mut self.shared.state.lock().unwrap().text_input)
    }

    /// Identifies the document that has focus.
    pub(crate) fn generation(&self) -> u64 {
        self.reports(|reports| reports.pending.generation())
    }

    /// Whether what comes from the input connection is for the document that has focus. It is not
    /// between the report that another one got focus and the `restartInput` that follows from it.
    pub(crate) fn is_connected(&self) -> bool {
        self.connection == Some(self.generation())
    }

    pub(crate) fn is_active(&self) -> bool {
        self.reported.is_some()
    }

    /// Runs `f` on the document, if there is one.
    pub(crate) fn with_client<R>(
        &self,
        app: &mut dyn ApplicationHandler,
        f: impl FnOnce(&mut Connection<'_>) -> R,
    ) -> Option<R> {
        with_text_input(app, self.shared.id, |client| {
            f(&mut Connection { client, shared: &self.shared })
        })
    }

    /// Makes an edit for the input method. Returns whether there is a document.
    pub(crate) fn edit(
        &mut self,
        app: &mut dyn ApplicationHandler,
        edit: impl FnOnce(&mut Connection<'_>) -> Edit,
    ) -> bool {
        // Keep what the application reported apart from what the document reports of this edit.
        let mut updates = self.reports(|reports| reports.pending.take());
        let result = self.with_client(app, |connection| {
            let asked = edit(connection);
            let mut reported = self.reports(|reports| reports.pending.take());
            let as_asked = reported.acknowledge(&asked, connection.client);
            let moved = reported.selection || reported.composition;
            updates.append(reported);
            (as_asked, moved)
        });
        self.reports(|reports| {
            updates.append(reports.pending.take());
            reports.pending = updates;
        });
        let Some((as_asked, moved)) = result else {
            return false;
        };
        self.edited = true;
        self.out_of_step |= !as_asked;
        self.outdated |= moved;
        true
    }

    /// `setSelection`. Returns whether there is a document.
    pub(crate) fn select(
        &mut self,
        app: &mut dyn ApplicationHandler,
        start: jint,
        end: jint,
    ) -> bool {
        let result = self.with_client(app, |connection| connection.set_selection(start, end));
        self.edited |= result.is_some();
        self.outdated |= result == Some(false);
        result.is_some()
    }

    /// Lets the document perform a command of the input method. Returns whether it did.
    pub(crate) fn perform(
        &mut self,
        app: &mut dyn ApplicationHandler,
        f: impl FnOnce(&mut Connection<'_>) -> bool,
    ) -> bool {
        self.edited = true;
        self.with_client(app, f).unwrap_or(false)
    }

    /// The window gained or lost focus, and with it perhaps the document in it. To be called before
    /// the application is told.
    pub(crate) fn focus_changed(&mut self, app: &mut dyn ApplicationHandler) {
        // The input method won't end it in this document any more.
        self.edit(app, |c| c.finish_composing_text());
        self.shared.state.lock().unwrap().text_input_changed(TextInputUpdate::Reset);
    }

    /// Finds out what the input method has to be told, after the application's callbacks of an
    /// iteration have run.
    ///
    /// `focused` is whether the view has input focus. Without it, the soft keyboard is left to
    /// Android: the focus may have gone to a window of the input method itself, which hiding the
    /// keyboard would dismiss.
    pub(crate) fn poll(&mut self, app: &mut dyn ApplicationHandler, focused: bool) -> Change {
        let updates = self.reports(|reports| reports.pending.take());
        if updates.reset {
            return self.reset(app, focused);
        }
        let edited = std::mem::take(&mut self.edited);
        if !self.is_active() || (updates.is_empty() && !edited && !self.out_of_step) {
            return Change::default();
        }
        if updates.traits || self.out_of_step || updates.text == Some(TextChange::Everything) {
            return self.restart(app);
        }
        self.outdated |= updates.text.is_some();
        if self.batch_depth > 0 {
            // `endBatchEdit` runs another iteration.
            self.edited = true;
            return Change::default();
        }
        let Some(current) = self.with_client(app, |connection| connection.reported()) else {
            return Change::default();
        };
        if self.reported != Some(current) {
            self.reported = Some(current);
            self.outdated = false;
            return Change { selection: Some(current), ..Change::default() };
        }
        if self.outdated { self.restart(app) } else { Change::default() }
    }

    /// There is another document, or none any more.
    fn reset(&mut self, app: &mut dyn ApplicationHandler, focused: bool) -> Change {
        let was_active = self.is_active();
        let mut change = self.restart(app);
        let active = self.is_active();
        self.shared.state.lock().unwrap().text_input_active = active;
        if !active {
            self.connections = 0;
            self.connection = None;
        }
        if !focused {
            return Change::default();
        }
        change.restart = active || was_active;
        change.soft_input = change.restart.then_some(active);
        change
    }

    /// Makes the input method start over with the document.
    fn restart(&mut self, app: &mut dyn ApplicationHandler) -> Change {
        self.batch_depth = 0;
        // The input method does not go on with a composition, so what it enters next would replace
        // it.
        self.edit(app, |c| c.finish_composing_text());
        // The new connection's `EditorInfo` carries the selection.
        self.reported = self.with_client(app, |connection| connection.reported());
        self.edited = false;
        self.outdated = false;
        self.out_of_step = false;
        Change { restart: true, ..Change::default() }
    }

    /// The event loop exits.
    pub(crate) fn stop(&mut self) -> Change {
        let active = self.reported.take().is_some();
        Change { restart: active, soft_input: active.then_some(false), selection: None }
    }

    pub(crate) fn begin_batch(&mut self) {
        self.batch_depth += 1;
    }

    /// Returns whether a batch edit is still in progress.
    pub(crate) fn end_batch(&mut self) -> bool {
        self.batch_depth = self.batch_depth.saturating_sub(1);
        self.batch_depth > 0
    }

    pub(crate) fn connection_created<'local>(
        &mut self,
        app: &mut dyn ApplicationHandler,
        env: &mut Env<'local>,
        out_attrs: &EditorInfo<'local>,
    ) {
        self.connections += 1;
        self.connection = Some(self.generation());
        // A new connection starts outside of any batch edit.
        self.batch_depth = 0;

        let current = self.with_client(app, |connection| {
            let traits = connection.client.traits();
            let input_type = input_type(&traits);
            let current = connection.reported();
            out_attrs.set_input_type(env, input_type as jint).unwrap();
            out_attrs.set_ime_options(env, ime_options(&traits) as jint).unwrap();
            out_attrs.set_initial_sel_start(env, current.selection.0).unwrap();
            out_attrs.set_initial_sel_end(env, current.selection.1).unwrap();
            let caps_mode = connection.cursor_caps_mode(env, input_type);
            out_attrs.set_initial_caps_mode(env, caps_mode as jint).unwrap();
            current
        });
        if self.is_active() {
            self.reported = current;
        }
    }

    /// Returns whether this was the newest connection, whose composition ends with it.
    pub(crate) fn connection_closed(&mut self) -> bool {
        self.connections = self.connections.saturating_sub(1);
        self.connections == 0
    }
}

fn clamp_length(n: jint) -> usize {
    n.max(0) as usize
}

fn input_type(traits: &TextInputTraits) -> u32 {
    if traits.read_only {
        return INPUT_TYPE_NULL;
    }
    let text = |variation: u32| {
        let mut flags = match traits.auto_capitalize {
            AutoCapitalize::Words => INPUT_TYPE_TEXT_FLAG_CAP_WORDS,
            AutoCapitalize::Sentences => INPUT_TYPE_TEXT_FLAG_CAP_SENTENCES,
            AutoCapitalize::Characters => INPUT_TYPE_TEXT_FLAG_CAP_CHARACTERS,
            _ => 0,
        };
        if traits.auto_correct {
            flags |= INPUT_TYPE_TEXT_FLAG_AUTO_CORRECT;
        }
        if !traits.suggestions {
            flags |= INPUT_TYPE_TEXT_FLAG_NO_SUGGESTIONS;
        }
        if traits.multiline {
            flags |= INPUT_TYPE_TEXT_FLAG_MULTI_LINE;
        }
        INPUT_TYPE_CLASS_TEXT | variation | flags
    };
    // Variations for which capitalization, correction and suggestions make no sense.
    let verbatim = |variation: u32| {
        let multiline = if traits.multiline { INPUT_TYPE_TEXT_FLAG_MULTI_LINE } else { 0 };
        INPUT_TYPE_CLASS_TEXT | variation | INPUT_TYPE_TEXT_FLAG_NO_SUGGESTIONS | multiline
    };
    match traits.purpose {
        Purpose::Password => verbatim(INPUT_TYPE_TEXT_VARIATION_PASSWORD),
        Purpose::Pin => INPUT_TYPE_CLASS_NUMBER | INPUT_TYPE_NUMBER_VARIATION_PASSWORD,
        Purpose::Number => {
            INPUT_TYPE_CLASS_NUMBER | INPUT_TYPE_NUMBER_FLAG_SIGNED | INPUT_TYPE_NUMBER_FLAG_DECIMAL
        },
        Purpose::Phone => INPUT_TYPE_CLASS_PHONE,
        Purpose::Url => verbatim(INPUT_TYPE_TEXT_VARIATION_URI),
        Purpose::Email => verbatim(INPUT_TYPE_TEXT_VARIATION_EMAIL_ADDRESS),
        Purpose::Date => INPUT_TYPE_CLASS_DATETIME | INPUT_TYPE_DATETIME_VARIATION_DATE,
        Purpose::Time => INPUT_TYPE_CLASS_DATETIME | INPUT_TYPE_DATETIME_VARIATION_TIME,
        Purpose::DateTime => INPUT_TYPE_CLASS_DATETIME,
        Purpose::Terminal => verbatim(INPUT_TYPE_TEXT_VARIATION_VISIBLE_PASSWORD),
        // `Normal`, `Search` (which only differs in its action) and future purposes.
        _ => text(0),
    }
}

fn ime_options(traits: &TextInputTraits) -> u32 {
    let action = match traits.enter_key {
        EnterKeyType::Done => IME_ACTION_DONE,
        EnterKeyType::Go => IME_ACTION_GO,
        EnterKeyType::Next => IME_ACTION_NEXT,
        EnterKeyType::Previous => IME_ACTION_PREVIOUS,
        EnterKeyType::Search => IME_ACTION_SEARCH,
        EnterKeyType::Send => IME_ACTION_SEND,
        _ if traits.purpose == Purpose::Search => IME_ACTION_SEARCH,
        _ if traits.multiline => IME_ACTION_NONE,
        _ => IME_ACTION_UNSPECIFIED,
    };
    // A multi-line field's enter key inserts a line break. There is no extracted text view to
    // edit in, so the fullscreen mode of landscape phones is declined.
    let enter = if traits.multiline { IME_FLAG_NO_ENTER_ACTION } else { 0 };
    action | enter | IME_FLAG_NO_FULLSCREEN
}

/// The `InputConnection` methods, on a document.
pub(crate) struct Connection<'a> {
    client: &'a mut dyn TextInputClient,
    shared: &'a Shared,
}

impl Connection<'_> {
    /// Converts an offset with the window's [`Utf16Anchor`]. `convert` runs unlocked, since it
    /// calls the document.
    fn convert(
        &self,
        convert: impl FnOnce(&mut Utf16Anchor, &dyn TextInputClient) -> usize,
    ) -> usize {
        let (mut anchor, revision) = {
            let reports = &self.shared.state.lock().unwrap().text_input;
            (reports.anchor, reports.pending.revision())
        };
        let offset = convert(&mut anchor, self.client);
        let reports = &mut self.shared.state.lock().unwrap().text_input;
        if reports.pending.revision() == revision {
            reports.anchor = anchor;
        }
        offset
    }

    fn utf16(&self, offset: usize) -> jint {
        let offset = self.convert(|anchor, client| anchor.to_utf16(client, offset));
        offset.min(jint::MAX as usize) as jint
    }

    /// Converts a UTF-16 offset from the input method, which may be out of range.
    fn utf8(&self, offset: jint) -> usize {
        self.convert(|anchor, client| anchor.to_utf8(client, clamp_length(offset)))
    }

    fn reported(&self) -> Reported {
        let selection = self.client.selection();
        let composition = match self.client.composition() {
            Some(range) => (self.utf16(range.start), self.utf16(range.end)),
            None => (-1, -1),
        };
        Reported {
            selection: (self.utf16(selection.start()), self.utf16(selection.end())),
            composition,
        }
    }

    fn is_secret(&self) -> bool {
        self.client.traits().is_secret()
    }

    pub(crate) fn text_before_cursor(&self, n: jint) -> String {
        if self.is_secret() {
            return String::new();
        }
        self.client.text_before_selection_utf16(clamp_length(n)).into_owned()
    }

    pub(crate) fn text_after_cursor(&self, n: jint) -> String {
        if self.is_secret() {
            return String::new();
        }
        self.client.text_after_selection_utf16(clamp_length(n)).into_owned()
    }

    pub(crate) fn selected_text(&self) -> Option<String> {
        let selection = self.client.selection();
        (!selection.is_collapsed() && !self.is_secret())
            .then(|| self.client.text(selection.range()).into_owned())
    }

    pub(crate) fn cursor_caps_mode(&self, env: &mut Env<'_>, req_modes: u32) -> u32 {
        let req_modes = req_modes
            & (INPUT_TYPE_TEXT_FLAG_CAP_CHARACTERS
                | INPUT_TYPE_TEXT_FLAG_CAP_WORDS
                | INPUT_TYPE_TEXT_FLAG_CAP_SENTENCES);
        if req_modes == 0 || self.is_secret() {
            return 0;
        }
        let before = self.client.text_before_selection_utf16(CAPS_MODE_CONTEXT);
        let offset = before.encode_utf16().count();
        android_view::caps_mode(env, &before, offset, req_modes)
    }

    pub(crate) fn delete_surrounding_text(&mut self, before: jint, after: jint) -> Edit {
        self.client.delete_surrounding_utf16(clamp_length(before), clamp_length(after))
    }

    pub(crate) fn delete_surrounding_text_in_code_points(
        &mut self,
        before: jint,
        after: jint,
    ) -> Edit {
        let (before, after) = (clamp_length(before), clamp_length(after));
        let client = &mut *self.client;
        let mut keep = client.selection().range();
        if let Some(composition) = client.composition() {
            keep = keep.start.min(composition.start)..keep.end.max(composition.end);
        }
        // A code point is at most two UTF-16 code units, so this context is long enough.
        let units = |n: usize| n.saturating_mul(2).min(isize::MAX as usize) as isize;
        let start = client.offset_by_utf16(keep.start, -units(before));
        let end = client.offset_by_utf16(keep.end, units(after));
        let before_bytes =
            client.text(start..keep.start).chars().rev().take(before).map(char::len_utf8).sum();
        let after_bytes = client.text(keep.end..end).chars().take(after).map(char::len_utf8).sum();
        client.delete_surrounding(before_bytes, after_bytes)
    }

    pub(crate) fn set_composing_text(&mut self, text: &str, new_cursor_position: jint) -> Edit {
        self.replace(text, new_cursor_position, true)
    }

    pub(crate) fn commit_text(&mut self, text: &str, new_cursor_position: jint) -> Edit {
        self.replace(text, new_cursor_position, false)
    }

    /// Replaces the composition or the selection. A positive `new_cursor_position` counts UTF-16
    /// code units from just before the end of `text`, another one from its start.
    fn replace(&mut self, text: &str, new_cursor_position: jint, composing: bool) -> Edit {
        let target = self.client.replacement_range();
        let (start, end) = (target.start, target.start + text.len());
        let position = new_cursor_position as isize;
        let caret = if position > 0 {
            end + (self.client.offset_by_utf16(target.end, position - 1) - target.end)
        } else {
            self.client.offset_by_utf16(start, position)
        };
        let composition = (composing && !text.is_empty()).then_some(start..end);
        self.client.edit(target, text, Selection::caret(caret), composition)
    }

    pub(crate) fn set_composing_region(&mut self, start: jint, end: jint) -> Edit {
        let (a, b) = (self.utf8(start), self.utf8(end));
        let range = a.min(b)..a.max(b);
        let selection = self.client.selection();
        self.client.edit(0..0, "", selection, (!range.is_empty()).then_some(range))
    }

    pub(crate) fn finish_composing_text(&mut self) -> Edit {
        self.client.finish_composition()
    }

    /// Returns whether the document has the selection that was asked for.
    fn set_selection(&mut self, start: jint, end: jint) -> bool {
        let wanted = (self.utf8(start), self.utf8(end));
        let current = |client: &dyn TextInputClient| {
            let selection = client.selection();
            (selection.anchor, selection.focus)
        };
        if current(self.client) != wanted {
            self.client.set_selection_offsets(wanted.0, wanted.1);
        }
        current(self.client) == wanted
    }

    pub(crate) fn perform_editor_action(&mut self, editor_action: jint) -> bool {
        let traits = self.client.traits();
        let enter_key = match editor_action as u32 & IME_MASK_ACTION {
            IME_ACTION_GO => EnterKeyType::Go,
            IME_ACTION_SEARCH => EnterKeyType::Search,
            IME_ACTION_SEND => EnterKeyType::Send,
            IME_ACTION_NEXT => EnterKeyType::Next,
            IME_ACTION_DONE => EnterKeyType::Done,
            IME_ACTION_PREVIOUS => EnterKeyType::Previous,
            _ if traits.multiline => {
                return self.client.perform_action(TextAction::InsertLineBreak);
            },
            _ => traits.enter_key,
        };
        self.client.perform_action(TextAction::Submit(enter_key))
    }

    pub(crate) fn perform_context_menu_action(&mut self, id: jint) -> bool {
        let action = match id {
            ID_SELECT_ALL => TextAction::SelectAll,
            ID_CUT => TextAction::Cut,
            ID_COPY => TextAction::Copy,
            ID_PASTE => TextAction::Paste,
            ID_UNDO => TextAction::Undo,
            ID_REDO => TextAction::Redo,
            _ => return false,
        };
        self.client.perform_action(action)
    }
}

pub(crate) fn owned(text: Option<String>) -> Option<Cow<'static, str>> {
    text.map(Cow::Owned)
}
