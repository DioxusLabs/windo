//! Android's `InputConnection`, working on the application's `TextInputClient`.
//!
//! The input method reads and edits the document that `Handler::text_input()` returns, with
//! offsets in UTF-16 code units that are converted through the client. What the application
//! reports through `windo_core::Window::send_ime_update()` is turned into
//! `InputMethodManager.updateSelection()` and `restartInput()` calls.
//!
//! The window only queues those reports. [`TextInput::take_updates`] and
//! [`TextInput::drop_updates`] are the two places that read the queue.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use android_view::jni::JNIEnv;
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
    INPUT_TYPE_TEXT_VARIATION_VISIBLE_PASSWORD, View,
};
use text_input_client::{
    AutoCapitalize, EnterKeyType, Purpose, Selection, TextAction, TextInputClient,
    TextInputClientExt, TextInputTraits, TextInputUpdate,
};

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

/// The selection and composition as `InputMethodManager.updateSelection` takes them: UTF-16
/// offsets, with `-1` for "no composition".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reported {
    selection: (jint, jint),
    composition: (jint, jint),
}

impl Reported {
    fn of(client: &dyn TextInputClient) -> Self {
        let selection = client.selection();
        let composition = match client.composition() {
            Some(range) => (utf16(client, range.start), utf16(client, range.end)),
            None => (-1, -1),
        };
        Self {
            selection: (utf16(client, selection.start()), utf16(client, selection.end())),
            composition,
        }
    }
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
        ctx.push_dynamic_deferred_callback(move |env: &mut JNIEnv<'_>, view: &View<'_>| {
            let imm = view.input_method_manager(env);
            if restart {
                imm.restart_input(env, view);
            }
            if let Some(Reported { selection, composition }) = selection {
                imm.update_selection(
                    env,
                    view,
                    selection.0,
                    selection.1,
                    composition.0,
                    composition.1,
                );
            }
            match soft_input {
                Some(true) => {
                    imm.show_soft_input(env, view, 0);
                },
                Some(false) => {
                    let window_token = view.window_token(env);
                    imm.hide_soft_input_from_window(env, &window_token, 0);
                },
                None => {},
            }
        });
    }
}

/// The backend's record of what the input method knows about the document.
#[derive(Debug)]
pub(crate) struct TextInput {
    /// The window's state, which holds the queue of the application's reports.
    shared: Arc<Shared>,
    /// What the input method was last told; `None` while there is no document.
    reported: Option<Reported>,
    /// The depth of the input method's `beginBatchEdit` calls.
    batch_depth: u32,
    /// Input connections that were created and not closed yet.
    connections: u32,
    /// Reports from the application that were taken ahead of an edit by the input method.
    pending: Pending,
    /// Whether the soft keyboard was on screen when the view lost input focus. A document that
    /// went away with the focus and comes back with it gets the keyboard it had, so one that
    /// was dismissed stays dismissed across a rotation or a visit to another window.
    visible_at_focus_loss: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Pending {
    restart: bool,
    text_changed: bool,
}

impl Pending {
    fn add(&mut self, update: TextInputUpdate) {
        match update {
            TextInputUpdate::Reset | TextInputUpdate::TraitsChanged => self.restart = true,
            TextInputUpdate::TextChanged { .. } => self.text_changed = true,
            // The selection is compared with what was reported, and the geometry is not
            // reported at all (`requestCursorUpdates` is declined).
            _ => {},
        }
    }
}

impl TextInput {
    pub(crate) fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            reported: None,
            batch_depth: 0,
            connections: 0,
            pending: Pending::default(),
            visible_at_focus_loss: None,
        }
    }

    /// Takes what the application reported through `Window::send_ime_update`.
    fn take_updates(&mut self) {
        let mut state = self.shared.state.lock().unwrap();
        while let Some(update) = state.requests.text_input_updates.pop() {
            self.pending.add(update);
        }
    }

    /// Drops the reports of what the input method changed itself, which it knows about.
    fn drop_updates(&self) {
        let mut state = self.shared.state.lock().unwrap();
        while state.requests.text_input_updates.pop().is_some() {}
    }

    pub(crate) fn focus_lost(&mut self, keyboard_visible: bool) {
        if self.reported.is_some() {
            self.visible_at_focus_loss = Some(keyboard_visible);
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.reported.is_some()
    }

    /// Compares the document with what the input method knows, after the application's
    /// callbacks of an iteration have run.
    ///
    /// `focused` is whether the view has input focus. A document that goes away with the focus
    /// leaves the soft keyboard to Android: the focus may have gone to a window of the input
    /// method itself, which hiding the keyboard would dismiss.
    pub(crate) fn poll(
        &mut self,
        client: Option<&mut dyn TextInputClient>,
        focused: bool,
    ) -> Change {
        let change = self.compare(client, focused);
        // While there is a document, `Window::request_ime_update` is ignored.
        self.shared.state.lock().unwrap().text_input_active = self.reported.is_some();
        change
    }

    fn compare(&mut self, client: Option<&mut dyn TextInputClient>, focused: bool) -> Change {
        let Some(client) = client else {
            self.drop_updates();
            self.pending = Pending::default();
            self.batch_depth = 0;
            if focused {
                self.visible_at_focus_loss = None;
            }
            if self.reported.take().is_none() {
                return Change::default();
            }
            if !focused {
                return Change::default();
            }
            return Change { restart: true, soft_input: Some(false), selection: None };
        };

        self.take_updates();
        let Pending { restart, text_changed } = std::mem::take(&mut self.pending);
        let current = Reported::of(client);

        let Some(reported) = self.reported else {
            self.reported = Some(current);
            let show = self.visible_at_focus_loss.take().unwrap_or(true);
            return Change { restart: true, soft_input: show.then_some(true), selection: None };
        };
        if restart {
            // The new connection's `EditorInfo` carries the selection.
            self.reported = Some(current);
            return Change { restart: true, ..Change::default() };
        }
        if self.batch_depth > 0 {
            // `endBatchEdit` runs another iteration.
            self.pending.text_changed = text_changed;
            return Change::default();
        }
        if current != reported {
            self.reported = Some(current);
            return Change { selection: Some(current), ..Change::default() };
        }
        // The text changed under the input method without anything it would be told about.
        Change { restart: text_changed, ..Change::default() }
    }

    /// Runs an edit by the input method. What it changes is not reported back as a change by
    /// the application; the next `poll` reports the resulting selection.
    pub(crate) fn edit<R>(
        &mut self,
        client: &mut dyn TextInputClient,
        edit: impl FnOnce(&mut dyn TextInputClient) -> R,
    ) -> R {
        self.take_updates();
        let result = edit(client);
        self.drop_updates();
        result
    }

    pub(crate) fn begin_batch(&mut self, client: &mut dyn TextInputClient) {
        self.batch_depth += 1;
        self.edit(client, |client| client.begin_batch());
    }

    pub(crate) fn end_batch(&mut self, client: &mut dyn TextInputClient) -> bool {
        if self.batch_depth == 0 {
            return false;
        }
        self.batch_depth -= 1;
        self.edit(client, |client| client.end_batch());
        self.batch_depth > 0
    }

    pub(crate) fn connection_created<'local>(
        &mut self,
        env: &mut JNIEnv<'local>,
        client: &mut dyn TextInputClient,
        out_attrs: &EditorInfo<'local>,
    ) {
        self.connections += 1;
        // A new connection starts outside of any batch edit.
        for _ in 0..std::mem::take(&mut self.batch_depth) {
            self.edit(client, |client| client.end_batch());
        }

        let traits = client.traits();
        let input_type = input_type(&traits);
        let current = Reported::of(client);
        out_attrs.set_input_type(env, input_type);
        out_attrs.set_ime_options(env, ime_options(&traits));
        out_attrs.set_initial_sel_start(env, current.selection.0);
        out_attrs.set_initial_sel_end(env, current.selection.1);
        let caps_mode = caps_mode(env, client, input_type);
        out_attrs.set_initial_caps_mode(env, caps_mode);
        self.reported = Some(current);
    }

    /// Returns whether this was the newest connection, whose composition ends with it.
    pub(crate) fn connection_closed(&mut self) -> bool {
        self.connections = self.connections.saturating_sub(1);
        self.connections == 0
    }
}

fn utf16(client: &dyn TextInputClient, offset: usize) -> jint {
    client.utf8_to_utf16(offset).min(jint::MAX as usize) as jint
}

/// Converts a UTF-16 offset from the input method, which may be out of range.
fn utf8(client: &dyn TextInputClient, offset: jint) -> usize {
    let len = client.utf8_to_utf16(client.len());
    client.utf16_to_utf8((offset.max(0) as usize).min(len))
}

fn utf8_range(client: &dyn TextInputClient, start: jint, end: jint) -> Range<usize> {
    let (a, b) = (utf8(client, start), utf8(client, end));
    a.min(b)..a.max(b)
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

fn caps_mode(env: &mut JNIEnv<'_>, client: &dyn TextInputClient, req_modes: u32) -> u32 {
    let req_modes = req_modes
        & (INPUT_TYPE_TEXT_FLAG_CAP_CHARACTERS
            | INPUT_TYPE_TEXT_FLAG_CAP_WORDS
            | INPUT_TYPE_TEXT_FLAG_CAP_SENTENCES);
    if req_modes == 0 {
        return 0;
    }
    let before = client.text_before_selection_utf16(CAPS_MODE_CONTEXT);
    let offset = before.encode_utf16().count();
    android_view::caps_mode(env, &before, offset, req_modes)
}

/// Moves the caret as `newCursorPosition` of `setComposingText` and `commitText` asks, where
/// `inserted` is the range the new text ended up in.
fn place_cursor(client: &mut dyn TextInputClient, inserted: Range<usize>, position: jint) {
    let target = if position > 0 {
        client.offset_by_utf16(inserted.end, position as isize - 1)
    } else {
        client.offset_by_utf16(inserted.start, position as isize)
    };
    if client.selection() != Selection::caret(target) {
        client.set_selection(Selection::caret(target));
    }
}

/// The `InputConnection` methods, on a document.
pub(crate) struct Connection<'a>(pub(crate) &'a mut dyn TextInputClient);

impl Connection<'_> {
    pub(crate) fn text_before_cursor(&self, n: jint) -> String {
        self.0.text_before_selection_utf16(clamp_length(n)).into_owned()
    }

    pub(crate) fn text_after_cursor(&self, n: jint) -> String {
        self.0.text_after_selection_utf16(clamp_length(n)).into_owned()
    }

    pub(crate) fn selected_text(&self) -> Option<String> {
        let selection = self.0.selection();
        (!selection.is_collapsed()).then(|| self.0.text(selection.range()).into_owned())
    }

    pub(crate) fn cursor_caps_mode(&self, env: &mut JNIEnv<'_>, req_modes: u32) -> u32 {
        caps_mode(env, self.0, req_modes)
    }

    pub(crate) fn delete_surrounding_text(&mut self, before: jint, after: jint) {
        self.0.delete_surrounding_utf16(clamp_length(before), clamp_length(after));
    }

    pub(crate) fn delete_surrounding_text_in_code_points(&mut self, before: jint, after: jint) {
        let (before, after) = (clamp_length(before), clamp_length(after));
        let mut keep = self.0.selection().range();
        if let Some(composition) = self.0.composition() {
            keep = keep.start.min(composition.start)..keep.end.max(composition.end);
        }
        // A code point is at most two UTF-16 code units, so this context is long enough.
        let units = |n: usize| n.saturating_mul(2).min(isize::MAX as usize) as isize;
        let start = self.0.offset_by_utf16(keep.start, -units(before));
        let end = self.0.offset_by_utf16(keep.end, units(after));
        let before_bytes: usize =
            self.0.text(start..keep.start).chars().rev().take(before).map(char::len_utf8).sum();
        let after_bytes: usize =
            self.0.text(keep.end..end).chars().take(after).map(char::len_utf8).sum();
        self.0.delete_surrounding(before_bytes, after_bytes);
    }

    pub(crate) fn set_composing_text(&mut self, text: &str, new_cursor_position: jint) {
        let start = self.0.replacement_range().start;
        self.0.set_composing_text(text, None);
        place_cursor(self.0, start..start + text.len(), new_cursor_position);
    }

    pub(crate) fn commit_text(&mut self, text: &str, new_cursor_position: jint) {
        let start = self.0.replacement_range().start;
        self.0.commit_text(text);
        place_cursor(self.0, start..start + text.len(), new_cursor_position);
    }

    pub(crate) fn set_composing_region(&mut self, start: jint, end: jint) {
        let range = utf8_range(self.0, start, end);
        self.0.set_composition((!range.is_empty()).then_some(range));
    }

    pub(crate) fn finish_composing_text(&mut self) {
        if self.0.composition().is_some() {
            self.0.finish_composition();
        }
    }

    pub(crate) fn set_selection(&mut self, start: jint, end: jint) {
        let selection = Selection::new(utf8(self.0, start), utf8(self.0, end));
        if self.0.selection() != selection {
            self.0.set_selection(selection);
        }
    }

    pub(crate) fn perform_editor_action(&mut self, editor_action: jint) -> bool {
        let traits = self.0.traits();
        let enter_key = match editor_action as u32 & IME_MASK_ACTION {
            IME_ACTION_GO => EnterKeyType::Go,
            IME_ACTION_SEARCH => EnterKeyType::Search,
            IME_ACTION_SEND => EnterKeyType::Send,
            IME_ACTION_NEXT => EnterKeyType::Next,
            IME_ACTION_DONE => EnterKeyType::Done,
            IME_ACTION_PREVIOUS => EnterKeyType::Previous,
            _ if traits.multiline => return self.0.perform_action(TextAction::InsertLineBreak),
            _ => traits.enter_key,
        };
        self.0.perform_action(TextAction::Submit(enter_key))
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
        self.0.perform_action(action)
    }
}

pub(crate) fn owned(text: Option<String>) -> Option<Cow<'static, str>> {
    text.map(Cow::Owned)
}
