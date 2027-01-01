//! Translation between `GameTextInput` and [`Ime`] events.
//!
//! `GameTextInput` keeps its own copy of the text in an Android `Editable`, lets the IME edit it,
//! and sends us the whole resulting state. We keep a model of the text that the application has,
//! and turn the difference between the two into events.

mod text;

use std::collections::VecDeque;
use std::fmt;
use std::ops::Range;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use android_activity::input::{ImeOptions, InputType, TextInputAction, TextInputState, TextSpan};
use android_activity::{AndroidApp, AndroidAppWaker};
use jni::errors::Result as JniResult;
use jni::objects::{JCharArray, JString};
use jni::sys::{jint, jobject};
use jni::{Env, JavaVM, bind_java_type, jni_sig, jni_str};
use tracing::warn;
use windo_core::event::Ime;
use windo_core::window::{
    ImeCapabilities, ImeHint, ImePurpose, ImeRequest, ImeRequestData, ImeRequestError,
    ImeSurroundingText,
};

pub(crate) use self::text::ImeAction;
use self::text::{EditorState, TextModel, byte_to_utf16_offset, edit_size, utf16_to_byte_offset};

bind_java_type! {
    EditorInfo => "android.view.inputmethod.EditorInfo",
    fields {
        initial_sel_start: jint,
        initial_sel_end: jint,
    }
}

bind_java_type! {
    InputConnection => "android.view.inputmethod.InputConnection",
}

bind_java_type! {
    Spannable => "android.text.Spannable",
    is_instance_of {
        JCharSequence,
    },
}

bind_java_type! {
    Editable => "android.text.Editable",
    type_map {
        Spannable => "android.text.Spannable",
    },
    is_instance_of {
        JCharSequence,
        Spannable,
    },
    methods {
        fn to_java_string {
            sig = () -> JString,
            name = "toString",
        },
    }
}

bind_java_type! {
    Selection => "android.text.Selection",
    methods {
        static fn get_selection_start(text: JCharSequence) -> jint,
        static fn get_selection_end(text: JCharSequence) -> jint,
    }
}

bind_java_type! {
    BaseInputConnection => "android.view.inputmethod.BaseInputConnection",
    type_map {
        Editable => "android.text.Editable",
        Spannable => "android.text.Spannable",
    },
    methods {
        fn get_editable() -> Editable,
        static fn get_composing_span_start(text: Spannable) -> jint,
        static fn get_composing_span_end(text: Spannable) -> jint,
    }
}

bind_java_type! {
    View => "android.view.View",
    type_map {
        EditorInfo => "android.view.inputmethod.EditorInfo",
        InputConnection => "android.view.inputmethod.InputConnection",
    },
    methods {
        fn on_create_input_connection(editor_info: EditorInfo) -> InputConnection,
    }
}

bind_java_type! {
    GameActivity => "com.google.androidgamesdk.GameActivity",
    type_map {
        EditorInfo => "android.view.inputmethod.EditorInfo",
    },
    methods {
        fn get_ime_editor_info() -> EditorInfo,
    }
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

/// How many states to compare an edit with to see if it is from before we replaced the text.
const MAX_STALE_STATES: usize = 4;

/// How long after replacing the IME's text we may still see edits of its previous text.
const STALE_STATE_TIMEOUT: Duration = Duration::from_secs(1);

/// Releases of the Enter key that arrive before this can't be repeats.
///
/// Android starts repeating keys after 400 ms, or later if the user configured it. This is less,
/// because we may have received the press late.
const ENTER_REPEAT_DELAY: Duration = Duration::from_millis(250);

/// The longest time between two repeats of the Enter key.
const ENTER_REPEAT_INTERVAL: Duration = Duration::from_millis(150);

/// How long to wait for a repeat or release of the Enter key.
const ENTER_RELEASE_TIMEOUT: Duration = Duration::from_secs(2);

/// `GameTextInput` rejects input past 5000 characters in single-line fields, so the history that we
/// let it accumulate for applications that don't report their text has to be limited.
const MAX_HISTORY_BYTES: usize = 2000;

/// The same limit for applications that report an excerpt of a longer text, which is at most
/// [`ImeSurroundingText::MAX_TEXT_BYTES`] long.
const MAX_EXCERPT_BYTES: usize = 4500;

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

/// Finds the presses of the Enter key of a hardware keyboard.
///
/// `GameTextInput` sends the same action for the press, each repeat and the release. Repeats are
/// ignored, since the last one can't be told apart from the release.
#[derive(Debug, Default, Clone, Copy)]
enum EnterKey {
    #[default]
    Released,
    Pressed(Instant),
    Repeating(Instant),
}

impl EnterKey {
    /// Returns whether the action received at `now` is a new press.
    fn is_press(&mut self, now: Instant) -> bool {
        let (is_press, next) = match *self {
            Self::Pressed(at) if now - at < ENTER_REPEAT_DELAY => (false, Self::Released),
            Self::Pressed(at) if now - at < ENTER_RELEASE_TIMEOUT => (false, Self::Repeating(now)),
            Self::Repeating(at) if now - at < ENTER_REPEAT_INTERVAL => {
                (false, Self::Repeating(now))
            },
            _ => (true, Self::Pressed(now)),
        };
        *self = next;
        is_press
    }
}

#[derive(Debug, Default)]
struct ImeState {
    capabilities: Option<ImeCapabilities>,
    has_focus: bool,
    /// Whether the keyboard was requested before the window got focus, which Android ignores.
    show_on_focus: bool,
    /// Whether to show the keyboard once more after calling [`restart_input`]. Android can lose a
    /// request made right after the window gained focus.
    show_after_restart: bool,
    hint_and_purpose: (ImeHint, ImePurpose),
    model: TextModel,
    /// The last state we received from or sent to the IME.
    editor: EditorState,
    /// Whether we ever received text from the IME. Always `false` with `NativeActivity`.
    received_text: bool,
    /// The states of the IME from before we replaced its text, until we see the new text.
    stale_editors: Vec<EditorState>,
    /// When we last replaced the text of the IME, until we see the new text.
    replaced_at: Option<Instant>,
    /// Whether the IME's text has to be replaced because it isn't valid Unicode.
    repair_pending: bool,
    /// Whether to call [`restart_input`] once the text that we set has been applied.
    restart_pending: bool,
    enter_key: EnterKey,
    /// Whether the application is handling the events returned by [`ImeHandler::handle_text`].
    dispatching: bool,
    /// The text that the application reported while `dispatching`.
    reported_text: Option<ImeSurroundingText>,
    pending: VecDeque<ImeAction>,
}

impl ImeState {
    /// Replaces the text of the IME with that of the model.
    fn set_editor_state(&mut self, app: &AndroidApp) {
        // The IME may have made edits that we haven't received yet.
        let current = self.current_text(app).map(|text| EditorState::from_android(&text));
        let editor = self.model.editor_state();
        app.set_text_input_state(editor.to_android());
        let previous = std::mem::replace(&mut self.editor, editor);
        if self.replaced_at.is_none() {
            self.stale_editors.clear();
        }
        self.add_stale_editor(previous);
        if let Some(current) = current {
            self.add_stale_editor(current);
        }
        self.replaced_at = Some(Instant::now());
        self.repair_pending = false;
        self.restart_pending = true;
    }

    /// Returns the text that the IME has now, even if we haven't received it yet.
    fn current_text(&self, app: &AndroidApp) -> Option<TextInputState> {
        // `android-activity` dereferences a null pointer if there never was any text.
        self.received_text.then(|| app.text_input_state())
    }

    fn add_stale_editor(&mut self, editor: EditorState) {
        if !self.stale_editors.contains(&editor) {
            if self.stale_editors.len() == MAX_STALE_STATES {
                self.stale_editors.remove(0);
            }
            self.stale_editors.push(editor);
        }
    }

    /// Whether `editor` is the result of editing the text from before we replaced it, which may
    /// have belonged to another text field.
    fn is_stale(&self, editor: &EditorState) -> bool {
        if self.replaced_at.is_none_or(|at| at.elapsed() >= STALE_STATE_TIMEOUT)
            || self.editor.same_text(editor)
        {
            return false;
        }
        let size = edit_size(&self.editor.text, &editor.text);
        self.stale_editors
            .iter()
            .any(|stale| stale.same_text(editor) || edit_size(&stale.text, &editor.text) < size)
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
        if self.model.matches(text)
            && (self.model.text.len() <= MAX_EXCERPT_BYTES || !self.model.preedit.is_empty())
        {
            return;
        }
        // The application changed its text or cursor by itself, which ends the composition.
        self.pending.extend(self.model.clear_preedit());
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

impl fmt::Debug for ImeHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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

    /// Forgets what the previous window requested, since the IME is disabled in new windows.
    pub(crate) fn reset(&self) {
        let mut state = self.lock();
        state.capabilities = None;
        state.show_on_focus = false;
        state.show_after_restart = false;
        state.pending.clear();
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
                state.enter_key = EnterKey::Released;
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
                state.show_after_restart = false;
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
            state.pending.extend(state.model.clear_preedit());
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
        // The release of a pressed key goes to the window that has focus.
        state.enter_key = EnterKey::Released;
        if has_focus && state.show_on_focus {
            state.show_soft_input(&self.app);
            state.set_editor_state(&self.app);
            state.show_after_restart = true;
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
        state.received_text = true;
        if state.capabilities.is_none() {
            return Vec::new();
        }

        let Some((editor, unpaired_surrogates)) = self.decode_text(&state, text) else {
            return Vec::new();
        };
        if state.is_stale(&editor) {
            state.add_stale_editor(editor);
            return Vec::new();
        }
        state.stale_editors.clear();
        state.replaced_at = None;
        self.report_cursor(&mut state, &editor);

        let actions = state.model.apply(&editor);
        // If nothing changed, the IME may still be about to insert the other half of the pair.
        state.repair_pending = unpaired_surrogates && !actions.is_empty();
        state.editor = editor;
        state.dispatching = true;
        actions
    }

    /// Converts text from the IME, and returns whether it has unpaired surrogates.
    fn decode_text(&self, state: &ImeState, text: &TextInputState) -> Option<(EditorState, bool)> {
        if !text.text.is_empty() || state.editor.text.is_empty() {
            return Some((EditorState::from_android(text), false));
        }
        // `android-activity` also reports an empty text if it failed to decode it, which happens
        // when the IME deletes half of a surrogate pair.
        query_editor_state(&self.app)
            .inspect_err(|err| warn!("Failed to query the text of the IME: {err:?}"))
            .ok()?
    }

    /// Tells the IME where the cursor is in `editor`, restarting it if we replaced its text.
    fn report_cursor(&self, state: &mut ImeState, editor: &EditorState) {
        let TextInputState { selection, compose_region, .. } = editor.to_android();

        // `GameTextInput` also reports the text that we set, but if the IME already edited it then
        // we may only see the result.
        if state.has_focus && std::mem::take(&mut state.restart_pending) {
            self.app.run_on_java_main_thread(Box::new({
                let app = self.app.clone();
                let show = std::mem::take(&mut state.show_after_restart);
                move || {
                    if let Err(err) = restart_input(&app, selection) {
                        warn!("Failed to restart the IME: {err:?}");
                    }
                    // Android can drop requests to show the keyboard made before the restart.
                    if show {
                        app.show_soft_input(true);
                    }
                }
            }));
        } else if state.editor != *editor {
            self.app.run_on_java_main_thread(Box::new({
                let app = self.app.clone();
                move || {
                    if let Err(err) = update_selection(&app, selection, compose_region) {
                        warn!("Failed to report the cursor to the IME: {err:?}");
                    }
                }
            }));
        }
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
        if state.repair_pending {
            state.set_editor_state(&self.app);
        }
    }

    /// Returns the text of the IME if it has edits that we haven't received yet.
    ///
    /// `android-activity` reports text after all other input, even if it was entered earlier.
    pub(crate) fn unreceived_text(&self) -> Option<TextInputState> {
        let state = self.lock();
        if state.capabilities.is_none() || state.replaced_at.is_some() {
            return None;
        }
        let text = state.current_text(&self.app)?;
        (EditorState::from_android(&text) != state.editor).then_some(text)
    }

    /// Handles the action key of the IME, or the Enter key of a hardware keyboard.
    pub(crate) fn handle_action(&self, action: TextInputAction) -> Vec<ImeAction> {
        let mut state = self.lock();
        if state.capabilities.is_none() {
            return Vec::new();
        }
        // Only hardware keys use this action.
        if action == TextInputAction::Unspecified && !state.enter_key.is_press(Instant::now()) {
            return Vec::new();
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
        let editor_info = env.as_cast::<GameActivity>(activity)?.get_ime_editor_info(env)?;
        editor_info.set_initial_sel_start(env, selection.start as jint)?;
        editor_info.set_initial_sel_end(env, selection.end as jint)?;
        input_method_manager.restart_input(env, view)
    })?;
    Ok(())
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
    })?;
    Ok(())
}

/// Reads the text directly from Java, and returns whether it has unpaired surrogates.
fn query_editor_state(app: &AndroidApp) -> JniResult<Option<(EditorState, bool)>> {
    let state = with_input_method_manager(app, |env, activity, view, _| {
        let editor_info = env.as_cast::<GameActivity>(activity)?.get_ime_editor_info(env)?;
        // This always returns the same object.
        let connection = non_null!(view.on_create_input_connection(env, &editor_info)?);
        let editable = env.cast_local::<BaseInputConnection>(connection)?.get_editable(env)?;

        // Converting this to a Rust string would lose unpaired surrogates. `bind_java_type!`
        // doesn't support `java.lang.String`.
        let text = editable.to_java_string(env)?;
        let chars = env.call_method(&text, jni_str!("toCharArray"), jni_sig!("()[C"), &[])?.l()?;
        let chars = env.cast_local::<JCharArray>(chars)?;
        let mut units = vec![0; chars.len(env)?];
        chars.get_region(env, 0, &mut units)?;

        let range =
            |start: jint, end: jint| Some(usize::try_from(start).ok()?..usize::try_from(end).ok()?);
        let selection = range(
            Selection::get_selection_start(env, &editable)?,
            Selection::get_selection_end(env, &editable)?,
        );
        let composing = range(
            BaseInputConnection::get_composing_span_start(env, &editable)?,
            BaseInputConnection::get_composing_span_end(env, &editable)?,
        );
        let selection = selection.unwrap_or(units.len()..units.len());
        Ok(Some(EditorState::from_utf16(&units, selection, composing)))
    })?;
    Ok(state.flatten())
}

/// Calls `f` with the activity, its focused view and the `InputMethodManager`, if there are any.
fn with_input_method_manager<T>(
    app: &AndroidApp,
    f: impl FnOnce(&mut Env<'_>, &Activity<'_>, &View<'_>, &InputMethodManager<'_>) -> JniResult<T>,
) -> JniResult<Option<T>> {
    let vm_ptr = non_null!(app.vm_as_ptr());
    let activity_ptr: jobject = non_null!(app.activity_as_ptr()).cast();

    // SAFETY: `AndroidApp` provides a valid `JavaVM` pointer, which was checked to be non-null.
    let jvm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
    jvm.attach_current_thread(|env| -> JniResult<Option<T>> {
        // SAFETY: The pointer is a global reference that stays valid until the `AndroidApp` is
        // dropped, which outlives `activity` because it is borrowed for this whole function.
        let activity = unsafe { env.as_cast_raw::<Activity>(&activity_ptr)? };
        let view = non_null!(activity.get_current_focus(env)?);
        let name = JString::new(env, "input_method")?;
        let service = non_null!(activity.get_system_service(env, &name)?);
        let input_method_manager = env.cast_local::<InputMethodManager>(service)?;
        f(env, &activity, &view, &input_method_manager).map(Some)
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

    #[test]
    fn utf16_offsets() {
        let state =
            EditorState { text: "é😀かb".into(), selection: 6..6, composing: Some(6..9) };
        let android = state.to_android();
        assert_eq!((android.selection.start, android.selection.end), (3, 3));
        assert_eq!(android.compose_region.map(|span| (span.start, span.end)), Some((3, 4)));
        assert_eq!(EditorState::from_android(&android), state);
    }

    #[test]
    fn stale_edits() {
        let editor = |text: &str| EditorState {
            text: text.into(),
            selection: text.len()..text.len(),
            composing: None,
        };
        let mut state = ImeState {
            editor: editor("two"),
            stale_editors: vec![editor("")],
            replaced_at: Some(Instant::now()),
            ..Default::default()
        };
        assert!(state.is_stale(&editor("")));
        assert!(state.is_stale(&editor("one")));
        assert!(!state.is_stale(&editor("two")));
        assert!(!state.is_stale(&editor("two3")));

        state.replaced_at = None;
        assert!(!state.is_stale(&editor("one")));
    }

    #[test]
    fn enter_key_presses() {
        let start = Instant::now();
        let presses = |times: &[u64]| {
            let mut key = EnterKey::default();
            let is_press = |&&ms: &&u64| key.is_press(start + Duration::from_millis(ms));
            times.iter().filter(is_press).copied().collect::<Vec<_>>()
        };
        assert_eq!(presses(&[0, 80, 150, 220]), [0, 150]);
        // Slow press
        assert_eq!(presses(&[0, 300, 500, 600]), [0, 500]);
        // Repeats
        assert_eq!(presses(&[0, 400, 450, 500, 510, 900, 950]), [0, 900]);
        assert_eq!(presses(&[0, 300, 350, 400, 410]), [0]);
        // Lost release
        assert_eq!(presses(&[0, 5000, 5100]), [0, 5000]);
    }

    #[test]
    fn input_types() {
        let with_action = |action: TextInputAction, flags: ImeOptions| {
            ImeOptions::from_bits_retain(i32::from(action) as u32) | flags
        };

        let (input_type, options) = editor_info(ImeHint::MULTILINE, ImePurpose::Normal);
        assert_eq!(input_type, InputType::TYPE_CLASS_TEXT | InputType::TYPE_TEXT_FLAG_MULTI_LINE);
        let flags = ImeOptions::IME_FLAG_NO_ENTER_ACTION | ImeOptions::IME_FLAG_NO_FULLSCREEN;
        assert_eq!(options, with_action(TextInputAction::None, flags));

        let (input_type, options) = editor_info(ImeHint::NONE, ImePurpose::Pin);
        assert_eq!(
            input_type,
            InputType::TYPE_CLASS_NUMBER | InputType::TYPE_NUMBER_VARIATION_PASSWORD
        );
        let flags =
            ImeOptions::IME_FLAG_NO_FULLSCREEN | ImeOptions::IME_FLAG_NO_PERSONALIZED_LEARNING;
        assert_eq!(options, with_action(TextInputAction::Done, flags));
    }
}
