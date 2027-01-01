//! Translation between `GameTextInput` and [`Ime`] events.
//!
//! `GameTextInput` keeps its own copy of the text in an Android `Editable`, lets the IME edit it,
//! and sends us the whole resulting state. We keep a model of the text that the application has,
//! and turn the difference between the two into events.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use android_activity::input::{ImeOptions, InputType, TextInputAction, TextInputState, TextSpan};
use android_activity::{AndroidApp, AndroidAppWaker};
use jni::errors::Result as JniResult;
use jni::objects::{JObject, JString, JValue};
use jni::sys::{jint, jobject};
use jni::{Env, JavaVM, bind_java_type, jni_sig, jni_str};
use tracing::warn;
use windo_core::event::Ime;
use windo_core::keyboard::{KeyCode, NamedKey};
use windo_core::window::{
    ImeCapabilities, ImeHint, ImePurpose, ImeRequest, ImeRequestData, ImeRequestError,
    ImeSurroundingText,
};

bind_java_type! {
    View => "android.view.View",
}

bind_java_type! {
    Activity => "android.app.Activity",
    type_map {
        View => "android.view.View",
    },
    methods {
        fn get_current_focus() -> View,
        fn get_system_service(name: JString) -> JObject,
    }
}

bind_java_type! {
    InputMethodManager => "android.view.inputmethod.InputMethodManager",
    type_map {
        View => "android.view.View",
    },
    methods {
        fn restart_input(view: View),
        fn update_selection(
            view: View,
            sel_start: jint,
            sel_end: jint,
            candidates_start: jint,
            candidates_end: jint,
        ),
    }
}

/// How long after replacing the IME's text we may still see its previous state.
const STALE_STATE_TIMEOUT: Duration = Duration::from_millis(200);

/// How long after an Enter key press its release may arrive.
const ENTER_RELEASE_TIMEOUT: Duration = Duration::from_millis(250);

/// `GameTextInput` rejects input past 5000 characters in single-line fields, so the history that we
/// let it accumulate for applications that don't report their text has to be limited.
const MAX_HISTORY_BYTES: usize = 2000;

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
    const ENTER: Self = Self::Key(NamedKey::Enter, KeyCode::Enter);

    fn clear_preedit() -> Self {
        Self::Ime(Ime::Preedit(String::new(), None))
    }
}

/// [`TextInputState`], but with byte offsets instead of Java's UTF-16 offsets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct EditorState {
    text: String,
    selection: Range<usize>,
    composing: Option<Range<usize>>,
}

impl EditorState {
    fn from_android(state: &TextInputState) -> Self {
        let range = |span: TextSpan| {
            let start = utf16_to_byte_offset(&state.text, span.start.min(span.end));
            let end = utf16_to_byte_offset(&state.text, span.start.max(span.end));
            start..end
        };
        Self {
            selection: range(state.selection),
            composing: state.compose_region.map(range).filter(|range| !range.is_empty()),
            text: state.text.clone(),
        }
    }

    fn same_text(&self, other: &Self) -> bool {
        self.text == other.text && self.selection == other.selection
    }

    fn to_android(&self) -> TextInputState {
        let span = |range: &Range<usize>| TextSpan {
            start: byte_to_utf16_offset(&self.text, range.start),
            end: byte_to_utf16_offset(&self.text, range.end),
        };
        TextInputState {
            text: self.text.clone(),
            selection: span(&self.selection),
            compose_region: self.composing.as_ref().map(span),
        }
    }
}

fn utf16_to_byte_offset(text: &str, utf16_offset: usize) -> usize {
    let mut utf16_len = 0;
    for (byte_offset, c) in text.char_indices() {
        if utf16_len >= utf16_offset {
            return byte_offset;
        }
        utf16_len += c.len_utf16();
    }
    text.len()
}

fn byte_to_utf16_offset(text: &str, byte_offset: usize) -> usize {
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

/// The text that the application has, assuming it applied all events we sent.
#[derive(Debug, Default)]
struct TextModel {
    /// The text, excluding the preedit.
    text: String,
    selection: Range<usize>,
    preedit: String,
    preedit_cursor: Option<(usize, usize)>,
    /// Whether the application reports its text to us.
    surrounding_text: bool,
}

impl TextModel {
    fn new(surrounding_text: Option<&ImeSurroundingText>) -> Self {
        let mut model = Self { surrounding_text: surrounding_text.is_some(), ..Default::default() };
        if let Some(surrounding_text) = surrounding_text {
            model.text = surrounding_text.text().to_owned();
            model.selection = selection_range(surrounding_text);
        }
        model
    }

    fn editor_state(&self) -> EditorState {
        EditorState { text: self.text.clone(), selection: self.selection.clone(), composing: None }
    }

    fn matches(&self, surrounding_text: &ImeSurroundingText) -> bool {
        self.text == surrounding_text.text() && self.selection == selection_range(surrounding_text)
    }

    /// Updates the model to `new`, returning what the application has to do to follow.
    fn apply(&mut self, new: &EditorState) -> Vec<ImeAction> {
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
            self.clear_preedit(actions);
            return;
        }

        // Find the edit that leaves the cursor where the IME has it, if possible.
        let before = &self.text[..self.selection.start];
        let after = &self.text[self.selection.end..];
        let kept_after = common_suffix_len(after, &new.text[new.selection.end..]);
        let cursor = new.text.len() - kept_after;
        let kept_before = common_prefix_len(before, &new.text[..cursor]);

        let before_bytes = before.len() - kept_before;
        let after_bytes = after.len() - kept_after;
        let inserted = &new.text[kept_before..cursor];
        let had_selection = !self.selection.is_empty();

        if before_bytes > 0 || after_bytes > 0 {
            let deleted_before = before[kept_before..].chars().count();
            let deleted_after = after[..after_bytes].chars().count();
            self.clear_preedit(actions);
            if self.surrounding_text {
                actions.push(ImeAction::Ime(Ime::DeleteSurrounding { before_bytes, after_bytes }));
            } else {
                // The application didn't tell us about its text, so it may not be what we think
                // it is, and byte counts could split a character.
                actions.extend(std::iter::repeat_n(ImeAction::BACKSPACE, deleted_before));
                actions.extend(std::iter::repeat_n(ImeAction::DELETE, deleted_after));
            }
        }

        if !inserted.is_empty() {
            self.commit(inserted, actions);
        } else {
            self.clear_preedit(actions);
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
        let (key, range) = if target < cursor {
            (ImeAction::ARROW_LEFT, target..cursor)
        } else {
            (ImeAction::ARROW_RIGHT, cursor..target)
        };
        actions.extend(std::iter::repeat_n(key, self.text[range].chars().count()));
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
            self.clear_preedit(actions);
        } else {
            actions.push(ImeAction::Ime(Ime::Commit(text.to_owned())));
            self.preedit.clear();
            self.preedit_cursor = None;
        }
        if enter {
            actions.push(ImeAction::ENTER);
        }
    }

    /// Makes the preedit part of the text, while the IME may still be composing it.
    fn commit_preedit(&mut self, actions: &mut Vec<ImeAction>) {
        if self.preedit.is_empty() {
            return;
        }
        let preedit = std::mem::take(&mut self.preedit);
        self.preedit_cursor = None;
        self.text.replace_range(self.selection.clone(), &preedit);
        let cursor = self.selection.start + preedit.len();
        self.selection = cursor..cursor;
        actions.push(ImeAction::Ime(Ime::Commit(preedit)));
    }

    fn clear_preedit(&mut self, actions: &mut Vec<ImeAction>) {
        if !self.preedit.is_empty() {
            actions.push(ImeAction::clear_preedit());
            self.preedit.clear();
            self.preedit_cursor = None;
        }
    }
}

fn selection_range(surrounding_text: &ImeSurroundingText) -> Range<usize> {
    let (cursor, anchor) = (surrounding_text.cursor(), surrounding_text.anchor());
    cursor.min(anchor)..cursor.max(anchor)
}

#[derive(Debug, Default)]
struct ImeState {
    capabilities: Option<ImeCapabilities>,
    has_focus: bool,
    /// Whether the keyboard was requested before the window got focus, which Android ignores.
    show_on_focus: bool,
    /// Whether to show the keyboard once more after the text that we set has been applied. Android
    /// can lose a request made right after the window gained focus.
    show_on_applied: bool,
    hint_and_purpose: (ImeHint, ImePurpose),
    model: TextModel,
    /// The last state we received from or sent to the IME.
    editor: EditorState,
    /// The state of the IME before we replaced it, and when we did.
    stale_editor: Option<(EditorState, Instant)>,
    /// Whether to call [`restart_input`] once the text that we set has been applied.
    restart_pending: bool,
    enter_pressed: Option<Instant>,
    /// Whether the application is handling the events returned by [`ImeHandler::handle_text`].
    dispatching: bool,
    /// The text that the application reported while `dispatching`.
    reported_text: Option<ImeSurroundingText>,
    pending: VecDeque<ImeAction>,
}

impl ImeState {
    /// Replaces the text of the IME with that of the model.
    fn set_editor_state(&mut self, app: &AndroidApp) {
        let editor = self.model.editor_state();
        app.set_text_input_state(editor.to_android());
        let previous = std::mem::replace(&mut self.editor, editor);
        self.stale_editor = Some((previous, Instant::now()));
        self.restart_pending = true;
    }

    fn show_soft_input(&mut self, app: &AndroidApp) {
        self.show_on_focus = !self.has_focus;
        app.show_soft_input(true);
    }

    fn set_editor_info(&self, app: &AndroidApp) {
        let (hint, purpose) = self.hint_and_purpose;
        let (input_type, options) = editor_info(hint, purpose);
        // This action is only used for the Enter key of hardware keyboards. The action of the IME
        // is part of `options`.
        app.set_ime_editor_info(input_type, TextInputAction::Unspecified, options);
    }

    /// Brings the IME in line with the text of the application, if it isn't already.
    fn sync_surrounding_text(&mut self, app: &AndroidApp, text: &ImeSurroundingText) {
        if self.model.matches(text) {
            return;
        }
        // The application changed its text or cursor by itself, which ends the composition.
        if !self.model.preedit.is_empty() {
            self.pending.push_back(ImeAction::clear_preedit());
        }
        self.model = TextModel::new(Some(text));
        self.set_editor_state(app);
    }
}

/// The IME state, shared between the event loop and windows.
pub(crate) struct ImeHandler {
    app: AndroidApp,
    waker: AndroidAppWaker,
    state: Mutex<ImeState>,
}

impl std::fmt::Debug for ImeHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImeHandler").field("state", &self.state).finish_non_exhaustive()
    }
}

impl ImeHandler {
    pub(crate) fn new(app: &AndroidApp) -> Self {
        Self { app: app.clone(), waker: app.create_waker(), state: Default::default() }
    }

    fn lock(&self) -> MutexGuard<'_, ImeState> {
        self.state.lock().unwrap()
    }

    pub(crate) fn capabilities(&self) -> Option<ImeCapabilities> {
        self.lock().capabilities
    }

    pub(crate) fn request(&self, request: ImeRequest) -> Result<(), ImeRequestError> {
        let mut state = self.lock();
        match request {
            ImeRequest::Enable(enable) => {
                if state.capabilities.is_some() {
                    // The user may have dismissed the keyboard.
                    state.show_soft_input(&self.app);
                    return Err(ImeRequestError::AlreadyEnabled);
                }
                let (capabilities, data) = enable.into_raw();
                state.capabilities = Some(capabilities);
                state.hint_and_purpose = data.hint_and_purpose.unwrap_or_default();
                state.model = TextModel::new(data.surrounding_text.as_ref());
                state.reported_text = None;
                state.enter_pressed = None;
                state.show_soft_input(&self.app);
                state.set_editor_info(&self.app);
                state.set_editor_state(&self.app);
                self.notify(&mut state, Ime::Enabled);
            },
            ImeRequest::Update(data) => {
                let Some(capabilities) = state.capabilities else {
                    return Err(ImeRequestError::NotEnabled);
                };
                self.update(&mut state, capabilities, data);
            },
            ImeRequest::Disable => {
                if state.capabilities.take().is_some() {
                    self.notify(&mut state, Ime::Disabled);
                }
                state.show_on_focus = false;
                state.show_on_applied = false;
                self.app.hide_soft_input(true);
            },
            _ => return Err(ImeRequestError::NotSupported),
        }
        Ok(())
    }

    fn update(&self, state: &mut ImeState, capabilities: ImeCapabilities, data: ImeRequestData) {
        if let Some(hint_and_purpose) = data.hint_and_purpose
            && capabilities.hint_and_purpose()
            && state.hint_and_purpose != hint_and_purpose
        {
            state.hint_and_purpose = hint_and_purpose;
            state.set_editor_info(&self.app);
            // This also ends the composition.
            if !state.model.preedit.is_empty() {
                state.pending.push_back(ImeAction::clear_preedit());
                state.model.preedit.clear();
                state.model.preedit_cursor = None;
            }
            state.set_editor_state(&self.app);
        }

        if let Some(text) = data.surrounding_text
            && capabilities.surrounding_text()
        {
            if state.dispatching {
                state.reported_text = Some(text);
            } else {
                state.sync_surrounding_text(&self.app, &text);
            }
        }

        if !state.pending.is_empty() {
            self.waker.wake();
        }
    }

    pub(crate) fn set_focus(&self, has_focus: bool) {
        let mut state = self.lock();
        state.has_focus = has_focus;
        if has_focus && state.show_on_focus {
            state.show_soft_input(&self.app);
            state.set_editor_state(&self.app);
            state.show_on_applied = true;
        } else if has_focus && state.capabilities.is_some() && state.model.preedit.is_empty() {
            // Android starts input again, so the IME has to be told where the cursor is now.
            state.set_editor_state(&self.app);
        }
    }

    fn notify(&self, state: &mut ImeState, event: Ime) {
        // `NativeActivity` only ever sends key events.
        if cfg!(feature = "game-activity") {
            state.pending.push_back(ImeAction::Ime(event));
            self.waker.wake();
        }
    }

    pub(crate) fn has_pending(&self) -> bool {
        !self.lock().pending.is_empty()
    }

    pub(crate) fn next_pending(&self) -> Option<ImeAction> {
        self.lock().pending.pop_front()
    }

    /// Handles new text from the IME. [`Self::finish_dispatch`] must be called after dispatching
    /// the returned actions.
    pub(crate) fn handle_text(&self, text: &TextInputState) -> Vec<ImeAction> {
        let mut state = self.lock();
        if state.capabilities.is_none() {
            return Vec::new();
        }

        let editor = EditorState::from_android(text);
        if let Some((stale, since)) = state.stale_editor.take()
            && since.elapsed() < STALE_STATE_TIMEOUT
            && stale.same_text(&editor)
            && !state.editor.same_text(&editor)
        {
            state.stale_editor = Some((stale, since));
            return Vec::new();
        }

        // `GameTextInput` also reports the text that we set.
        if std::mem::take(&mut state.restart_pending) && state.has_focus && state.editor == editor {
            self.app.run_on_java_main_thread(Box::new({
                let app = self.app.clone();
                let selection = text.selection;
                let show = std::mem::take(&mut state.show_on_applied);
                move || {
                    if let Err(err) = restart_input(&app, selection) {
                        warn!("Failed to restart the IME: {err}");
                    }
                    // Android can drop requests to show the keyboard made before the restart.
                    if show {
                        app.show_soft_input(true);
                    }
                }
            }));
        } else if state.editor != editor {
            self.app.run_on_java_main_thread(Box::new({
                let app = self.app.clone();
                let (selection, compose_region) = (text.selection, text.compose_region);
                move || {
                    if let Err(err) = update_selection(&app, selection, compose_region) {
                        warn!("Failed to report the cursor to the IME: {err}");
                    }
                }
            }));
        }

        let actions = state.model.apply(&editor);
        state.editor = editor;
        state.dispatching = true;
        actions
    }

    pub(crate) fn finish_dispatch(&self) {
        let mut state = self.lock();
        state.dispatching = false;
        let reported_text = state.reported_text.take();
        if state.capabilities.is_none() {
            return;
        }
        if let Some(text) = reported_text {
            state.sync_surrounding_text(&self.app, &text);
        } else if !state.model.surrounding_text
            && state.model.preedit.is_empty()
            && state.model.text.len() > MAX_HISTORY_BYTES
        {
            state.model = TextModel::new(None);
            state.set_editor_state(&self.app);
        }
    }

    /// Handles the action key of the IME, or the Enter key of a hardware keyboard.
    pub(crate) fn handle_action(&self, action: TextInputAction) -> Vec<ImeAction> {
        let mut state = self.lock();
        if state.capabilities.is_none() {
            return Vec::new();
        }
        // `GameTextInput` sends the action for both the press and the release of a hardware key.
        if action == TextInputAction::Unspecified {
            if let Some(pressed) = state.enter_pressed.take()
                && pressed.elapsed() < ENTER_RELEASE_TIMEOUT
            {
                return Vec::new();
            }
            state.enter_pressed = Some(Instant::now());
        }

        let mut actions = Vec::new();
        // IMEs don't finish the composition before sending the action.
        state.model.commit_preedit(&mut actions);
        actions.push(ImeAction::ENTER);
        if !state.model.surrounding_text {
            // We don't know what the application does to its text, so start over.
            state.model = TextModel::new(None);
            state.set_editor_state(&self.app);
        }
        actions
    }
}

/// Makes the IME abandon its composition and look at the text and editor info again.
///
/// `GameTextInput` only does this itself since version 4.4. Before that, it also doesn't tell the
/// IME where the cursor is when input starts, which makes some IMEs misplace it.
fn restart_input(app: &AndroidApp, selection: TextSpan) -> JniResult<()> {
    with_input_method_manager(app, |env, activity, view, input_method_manager| {
        // The IME may start input again later, so `updateSelection` isn't enough.
        let editor_info = env
            .call_method(
                activity,
                jni_str!("getImeEditorInfo"),
                jni_sig!("()Landroid/view/inputmethod/EditorInfo;"),
                &[],
            )?
            .l()?;
        for (field, offset) in [
            (jni_str!("initialSelStart"), selection.start),
            (jni_str!("initialSelEnd"), selection.end),
        ] {
            env.set_field(&editor_info, field, jni_sig!("I"), JValue::Int(offset as jint))?;
        }
        input_method_manager.restart_input(env, view)
    })
}

/// Tells the IME where the cursor and the text being composed are.
///
/// `GameTextInput` only does this itself since version 4.4.
fn update_selection(
    app: &AndroidApp,
    selection: TextSpan,
    compose_region: Option<TextSpan>,
) -> JniResult<()> {
    let (compose_start, compose_end) =
        compose_region.map_or((-1, -1), |region| (region.start as jint, region.end as jint));
    with_input_method_manager(app, |env, _, view, input_method_manager| {
        input_method_manager.update_selection(
            env,
            view,
            selection.start as jint,
            selection.end as jint,
            compose_start,
            compose_end,
        )
    })
}

/// Calls `f` with the activity, its focused view and the `InputMethodManager`, if there are any.
fn with_input_method_manager(
    app: &AndroidApp,
    f: impl FnOnce(&mut Env<'_>, &JObject<'_>, &View<'_>, &InputMethodManager<'_>) -> JniResult<()>,
) -> JniResult<()> {
    let vm_ptr = app.vm_as_ptr();
    let activity_ptr: jobject = app.activity_as_ptr().cast();
    if vm_ptr.is_null() || activity_ptr.is_null() {
        return Ok(());
    }

    // SAFETY: `AndroidApp` provides a valid `JavaVM` pointer, which was checked to be non-null.
    let jvm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
    jvm.attach_current_thread(|env| -> JniResult<()> {
        // SAFETY: The pointer is a global reference that stays valid until the `AndroidApp` is
        // dropped, which outlives `activity` because it is borrowed for this whole function.
        let activity = unsafe { env.as_cast_raw::<Activity>(&activity_ptr)? };
        let view = activity.get_current_focus(env)?;
        if view.is_null() {
            return Ok(());
        }
        let name = JString::new(env, "input_method")?;
        let service = activity.get_system_service(env, &name)?;
        if service.is_null() {
            return Ok(());
        }
        let input_method_manager = env.cast_local::<InputMethodManager>(service)?;
        f(env, &activity, &view, &input_method_manager)
    })
}

fn editor_info(hint: ImeHint, purpose: ImePurpose) -> (InputType, ImeOptions) {
    let hidden = hint.contains(ImeHint::HIDDEN_TEXT);
    let number = InputType::TYPE_CLASS_NUMBER;
    let date_time = InputType::TYPE_CLASS_DATETIME;
    let text = InputType::TYPE_CLASS_TEXT;

    let mut input_type = match purpose {
        ImePurpose::Pin => number | InputType::TYPE_NUMBER_VARIATION_PASSWORD,
        ImePurpose::Number if hidden => number | InputType::TYPE_NUMBER_VARIATION_PASSWORD,
        ImePurpose::Number => {
            number | InputType::TYPE_NUMBER_FLAG_SIGNED | InputType::TYPE_NUMBER_FLAG_DECIMAL
        },
        ImePurpose::Phone => InputType::TYPE_CLASS_PHONE,
        ImePurpose::Date => date_time | InputType::TYPE_DATETIME_VARIATION_DATE,
        ImePurpose::Time => date_time | InputType::TYPE_DATETIME_VARIATION_TIME,
        ImePurpose::DateTime => date_time | InputType::TYPE_DATETIME_VARIATION_NORMAL,
        ImePurpose::Password => text | InputType::TYPE_TEXT_VARIATION_PASSWORD,
        _ if hidden => text | InputType::TYPE_TEXT_VARIATION_PASSWORD,
        ImePurpose::Url => text | InputType::TYPE_TEXT_VARIATION_URI,
        ImePurpose::Email => text | InputType::TYPE_TEXT_VARIATION_EMAIL_ADDRESS,
        // Many IMEs ignore `NO_SUGGESTIONS`, but none compose text in a visible password.
        ImePurpose::Terminal => {
            text | InputType::TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                | InputType::TYPE_TEXT_FLAG_NO_SUGGESTIONS
        },
        _ => text | InputType::TYPE_TEXT_VARIATION_NORMAL,
    };

    let is_text = input_type & InputType::TYPE_MASK_CLASS == text;
    if is_text {
        for (hint_flag, type_flag) in [
            (ImeHint::SPELLCHECK, InputType::TYPE_TEXT_FLAG_AUTO_CORRECT),
            (ImeHint::AUTO_CAPITALIZATION, InputType::TYPE_TEXT_FLAG_CAP_SENTENCES),
            (ImeHint::TITLECASE, InputType::TYPE_TEXT_FLAG_CAP_WORDS),
            (ImeHint::UPPERCASE, InputType::TYPE_TEXT_FLAG_CAP_CHARACTERS),
            (ImeHint::MULTILINE, InputType::TYPE_TEXT_FLAG_MULTI_LINE),
        ] {
            if hint.contains(hint_flag) {
                input_type |= type_flag;
            }
        }
    }

    let (action, mut options) = if is_text && hint.contains(ImeHint::MULTILINE) {
        (TextInputAction::None, ImeOptions::IME_FLAG_NO_ENTER_ACTION)
    } else {
        (TextInputAction::Done, ImeOptions::IME_NULL)
    };
    options |= ImeOptions::from_bits_retain(i32::from(action) as u32);
    // The fullscreen editor of landscape mode would cover the window.
    options |= ImeOptions::IME_FLAG_NO_FULLSCREEN;
    if hint.contains(ImeHint::LATIN) {
        options |= ImeOptions::IME_FLAG_FORCE_ASCII;
    }
    if hint.contains(ImeHint::SENSITIVE_DATA)
        || hidden
        || matches!(purpose, ImePurpose::Password | ImePurpose::Pin)
    {
        options |= ImeOptions::IME_FLAG_NO_PERSONALIZED_LEARNING;
    }

    (input_type, options)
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
    fn utf16_offsets() {
        let state = editor("é😀|[か]b");
        let android = state.to_android();
        assert_eq!((android.selection.start, android.selection.end), (3, 3));
        assert_eq!(android.compose_region.map(|span| (span.start, span.end)), Some((3, 4)));
        assert_eq!(EditorState::from_android(&android), state);
    }

    #[test]
    fn input_types() {
        let (input_type, options) = editor_info(ImeHint::MULTILINE, ImePurpose::Normal);
        assert_eq!(input_type.bits(), 0x20001);
        assert_eq!(options.bits(), 0x4200_0001);

        let (input_type, options) = editor_info(ImeHint::NONE, ImePurpose::Pin);
        assert_eq!(input_type.bits(), 0x12);
        assert_eq!(options.bits(), 0x0300_0006);
    }
}
