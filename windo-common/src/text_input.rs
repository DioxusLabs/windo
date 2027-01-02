//! Text input through [`ApplicationHandler::text_input`] for backends whose input method interface
//! is made of events and requests.
//!
//! The backend registers each of its windows with a [`TextInputRegistry`], forwards the text input
//! methods of `Window` to the [`WindowTextInput`] it gets, and runs the application wrapped in a
//! [`TextInputHandler`]. That applies `Ime` events to the document that has focus, and makes the
//! requests that keep the input method in line with it.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use windo_core::application::ApplicationHandler;
use windo_core::application::macos::ApplicationHandlerExtMacOS;
use windo_core::event::{DeviceEvent, DeviceId, Ime, StartCause, WindowEvent};
use windo_core::event_loop::ActiveEventLoop;
use windo_core::text_input::text_input_client::{PendingUpdates, TextInputClientExt};
use windo_core::text_input::{
    TextInputClient, TextInputUpdate, apply_ime_event, ime_request_data, with_text_input,
};
use windo_core::window::{
    ImeCapabilities, ImeEnableRequest, ImeRequest, ImeRequestData, ImeRequestError, WindowId,
};

/// Whether enabling the input method is what shows the on-screen keyboard, which makes disabling
/// it the only way there is to dismiss the keyboard. Elsewhere there is no keyboard to control,
/// and the input method stays enabled.
const IME_IS_KEYBOARD: bool = cfg!(any(target_os = "android", target_os = "ios"));

type RequestImeUpdate = dyn Fn(ImeRequest) -> Result<(), ImeRequestError> + Send + Sync;
type ResetIme = dyn Fn() + Send + Sync;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The use of a window's input method for one document, from when it is enabled or reset until it
/// is disabled or reset again.
///
/// A backend that queues [`Ime`] events keeps [`TextInputRegistry::session`] with each, from when
/// the input method sent it, and drops the event if that is not the session any more when its turn
/// comes. The document that it was for is gone then.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImeSession(u64);

#[derive(Debug, Default)]
struct State {
    /// What the application reported and the input method has not been told yet.
    updates: PendingUpdates,
    /// The last of `show_keyboard` (`true`) and `hide_keyboard` (`false`).
    keyboard: Option<bool>,
    /// What the input method was last told, if it is enabled for a document.
    sent: Option<ImeRequestData>,
    /// The application has a document, whether or not the input method is enabled for it.
    has_document: bool,
    /// Another one each time the input method was disabled or reset.
    session: ImeSession,
    /// The document did something else than the input method asked for and now takes for done.
    out_of_step: bool,
    /// The input method is composing text, going by its events.
    composing: bool,
    /// The backend refused to enable the input method for this document.
    unsupported: bool,
    /// The application dismissed the on-screen keyboard of the focused document.
    keyboard_hidden: bool,
}

/// The text input of one window.
pub struct WindowTextInput {
    id: WindowId,
    state: Mutex<State>,
    request: Box<RequestImeUpdate>,
    reset: Option<Box<ResetIme>>,
}

impl fmt::Debug for WindowTextInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WindowTextInput")
            .field("id", &self.id)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl WindowTextInput {
    /// `Window::show_keyboard`.
    pub fn show_keyboard(&self) {
        lock(&self.state).keyboard = Some(true);
    }

    /// `Window::hide_keyboard`.
    pub fn hide_keyboard(&self) {
        lock(&self.state).keyboard = Some(false);
    }

    /// `Window::text_input_changed`.
    pub fn text_input_changed(&self, update: TextInputUpdate) {
        let mut state = lock(&self.state);
        if update == TextInputUpdate::Reset {
            // That was about the last document.
            state.keyboard = None;
        }
        state.updates.push(update);
    }

    /// `Window::request_ime_update`: ignored while there is a document, which the input method gets
    /// its state from.
    pub fn request_ime_update(&self, request: ImeRequest) -> Result<(), ImeRequestError> {
        if lock(&self.state).has_document {
            return Ok(());
        }
        (self.request)(request)
    }

    /// Tell the input method what the application changed, if it changed anything.
    fn flush(&self, app: &mut dyn ApplicationHandler) {
        // The application and the backend are called with the state unlocked: both may use the
        // window.
        let (updates, sent, hidden, composing, out_of_step) = {
            let mut state = lock(&self.state);
            let updates = state.updates.take();
            let keyboard = state.keyboard.take().filter(|_| IME_IS_KEYBOARD);
            if updates.is_empty() && keyboard.is_none() {
                return;
            }
            if updates.reset {
                // Another document: what was true of the last one may not be of this one.
                state.unsupported = false;
                state.keyboard_hidden = false;
            }
            if let Some(shown) = keyboard {
                state.keyboard_hidden = !shown;
            }
            if state.unsupported {
                return;
            }
            let out_of_step = std::mem::take(&mut state.out_of_step);
            (updates, state.sent.clone(), state.keyboard_hidden, state.composing, out_of_step)
        };

        let document = with_text_input(app, self.id, |client| {
            (ime_request_data(client), client.composition().is_some())
        });
        lock(&self.state).has_document = document.is_some();
        let abandoned = composing && !document.as_ref().is_some_and(|(_, composing)| *composing);
        let data = document.map(|(data, _)| data).filter(|_| !hidden);
        let mut reset = updates.reset || abandoned;
        if reset {
            lock(&self.state).composing = false;
            if let (Some(reset_ime), Some(_), Some(_)) = (&self.reset, &sent, &data) {
                lock(&self.state).session.0 += 1;
                reset_ime();
                reset = false;
            }
        }

        let (disable, mut request) = plan_requests(sent.as_ref(), reset, data.as_ref());
        if out_of_step && request.is_none() {
            request = data.clone().filter(|_| !disable).map(ImeRequest::Update);
        }
        if disable {
            self.disable();
        }
        if let Some(request) = request {
            let mut result = (self.request)(request.clone());
            if let Err(ImeRequestError::AlreadyEnabled) = result {
                // The application enabled it itself before it had a document.
                self.disable();
                result = (self.request)(request);
            }
            let mut state = lock(&self.state);
            match result {
                Ok(()) => state.sent = data,
                Err(_) if state.sent.is_none() => state.unsupported = true,
                Err(_) => {},
            }
        }
    }

    fn disable(&self) {
        {
            let mut state = lock(&self.state);
            state.sent = None;
            state.session.0 += 1;
        }
        let _ = (self.request)(ImeRequest::Disable);
    }

    /// Apply an event to the document that has focus. Returns `false` if it is for the application.
    fn apply(&self, app: &mut dyn ApplicationHandler, ime: &Ime) -> bool {
        // If the application switched documents, the event is from before the input method knows.
        let (switched, session) = {
            let state = lock(&self.state);
            (state.updates.reset, state.session)
        };
        if switched {
            self.flush(app);
        }
        {
            let state = lock(&self.state);
            if state.session != session {
                return true;
            }
            // The end of a composition that is not the input method's: the document has its own.
            let ends = match ime {
                Ime::Preedit(text, _) => text.is_empty(),
                Ime::Disabled => true,
                _ => false,
            };
            if ends && !state.composing && state.has_document {
                return true;
            }
        }

        // Keep what the application reported apart from what the document reports of this edit.
        let mut updates = lock(&self.state).updates.take();
        let applied = with_text_input(app, self.id, |client| {
            let edit = apply_ime_event(client, ime);
            let mut reported = lock(&self.state).updates.take();
            let composes = matches!(ime, Ime::Preedit(text, _) if !text.is_empty());
            if let Some(edit) = edit {
                if !reported.acknowledge(&edit, client) {
                    lock(&self.state).out_of_step = true;
                    if composes {
                        // The input method can't go on from what the document has instead. Leave
                        // that as text; `flush` resets the input method.
                        client.finish_composition();
                        reported.append(lock(&self.state).updates.take());
                    }
                }
                // The caret moved: the candidate window has to follow it.
                reported.push(TextInputUpdate::LayoutChanged);
            }
            updates.append(reported);
            let mut state = lock(&self.state);
            match ime {
                Ime::Preedit(..) => state.composing = composes,
                Ime::Commit(_) | Ime::Disabled => state.composing = false,
                Ime::Enabled | Ime::DeleteSurrounding { .. } => {},
            }
        })
        .is_some();
        let mut state = lock(&self.state);
        updates.append(state.updates.take());
        state.updates = updates;
        applied
    }
}

/// The requests that bring an input method that was last told `sent` (`None`: it is disabled)
/// to `data` (`None`: it should be disabled): whether to disable it, and what to send after.
fn plan_requests(
    sent: Option<&ImeRequestData>,
    reset: bool,
    data: Option<&ImeRequestData>,
) -> (bool, Option<ImeRequest>) {
    // Disabling is also the only way there is to make an input method drop its state.
    let disable = sent.is_some() && (reset || data.is_none());
    let request = match (sent.filter(|_| !disable), data) {
        (_, None) => None,
        (Some(sent), Some(data)) if sent == data => None,
        (Some(_), Some(data)) => Some(ImeRequest::Update(data.clone())),
        (None, Some(data)) => {
            let capabilities = ImeCapabilities::new()
                .with_hint_and_purpose()
                .with_cursor_area()
                .with_surrounding_text();
            let request = ImeEnableRequest::new(capabilities, data.clone())
                .expect("the request data matches the capabilities");
            Some(ImeRequest::Enable(request))
        },
    };
    (disable, request)
}

/// The text input of every window of an event loop.
#[derive(Clone, Debug, Default)]
pub struct TextInputRegistry {
    windows: Arc<Mutex<Vec<Weak<WindowTextInput>>>>,
}

impl TextInputRegistry {
    /// Add a window, for as long as the returned value is alive.
    ///
    /// `request` is the backend's own `Window::request_ime_update`.
    pub fn register(
        &self,
        id: WindowId,
        request: impl Fn(ImeRequest) -> Result<(), ImeRequestError> + Send + Sync + 'static,
    ) -> Arc<WindowTextInput> {
        self.add(id, Box::new(request), None)
    }

    /// Like [`register`](Self::register), for a backend that can make the input method drop what
    /// it is composing, with `reset`, without disabling it. Disabling it can switch it off for the
    /// user.
    pub fn register_with_reset(
        &self,
        id: WindowId,
        request: impl Fn(ImeRequest) -> Result<(), ImeRequestError> + Send + Sync + 'static,
        reset: impl Fn() + Send + Sync + 'static,
    ) -> Arc<WindowTextInput> {
        self.add(id, Box::new(request), Some(Box::new(reset)))
    }

    fn add(
        &self,
        id: WindowId,
        request: Box<RequestImeUpdate>,
        reset: Option<Box<ResetIme>>,
    ) -> Arc<WindowTextInput> {
        let mut state = State::default();
        // Whether there is a document is not known yet.
        state.updates.push(TextInputUpdate::Reset);
        let window = Arc::new(WindowTextInput { id, state: Mutex::new(state), request, reset });
        lock(&self.windows).push(Arc::downgrade(&window));
        window
    }

    /// The current session of the window's input method.
    pub fn session(&self, id: WindowId) -> ImeSession {
        let window = self.windows().into_iter().find(|window| window.id == id);
        window.map_or_else(ImeSession::default, |window| lock(&window.state).session)
    }

    fn windows(&self) -> Vec<Arc<WindowTextInput>> {
        let mut windows = lock(&self.windows);
        windows.retain(|window| window.strong_count() > 0);
        windows.iter().filter_map(Weak::upgrade).collect()
    }

    /// Tell the input method of every window what the application changed.
    fn flush(&self, app: &mut dyn ApplicationHandler) {
        for window in self.windows() {
            window.flush(app);
        }
    }

    /// Apply an event to the document that has focus in the window. Returns `false` if it is for
    /// the application.
    fn apply(&self, app: &mut dyn ApplicationHandler, id: WindowId, ime: &Ime) -> bool {
        let window = self.windows().into_iter().find(|window| window.id == id);
        window.is_some_and(|window| window.apply(app, ime))
    }

    /// The window got or lost focus, and with it perhaps the document in it. To be called before
    /// the application is told.
    fn focus_changed(&self, app: &mut dyn ApplicationHandler, id: WindowId) {
        if let Some(window) = self.windows().into_iter().find(|window| window.id == id) {
            // The input method won't end it in this document any more.
            with_text_input(app, id, |client| client.finish_composition());
            window.text_input_changed(TextInputUpdate::Reset);
        }
    }

    fn remove(&self, id: WindowId) {
        lock(&self.windows).retain(|window| window.upgrade().is_some_and(|window| window.id != id));
    }
}

/// Runs an [`ApplicationHandler`] whose [`text_input`](ApplicationHandler::text_input) is served
/// by `Ime` events and requests.
///
/// It keeps nothing between callbacks, so it can be recreated at any time.
#[derive(Debug)]
pub struct TextInputHandler<A> {
    app: A,
    registry: TextInputRegistry,
}

impl<A: ApplicationHandler> TextInputHandler<A> {
    pub fn new(app: A, registry: TextInputRegistry) -> Self {
        Self { app, registry }
    }

    fn flush(&mut self) {
        self.registry.flush(&mut self.app);
    }
}

#[deny(clippy::missing_trait_methods)]
impl<A: ApplicationHandler> ApplicationHandler for TextInputHandler<A> {
    fn new_events(&mut self, event_loop: &dyn ActiveEventLoop, cause: StartCause) {
        self.app.new_events(event_loop, cause);
        self.flush();
    }

    fn resumed(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.app.resumed(event_loop);
        self.flush();
    }

    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.app.can_create_surfaces(event_loop);
        self.flush();
    }

    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.app.proxy_wake_up(event_loop);
        self.flush();
    }

    fn window_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::Ime(ime) if self.registry.apply(&mut self.app, window_id, &ime) => {},
            WindowEvent::Focused(_) => {
                self.registry.focus_changed(&mut self.app, window_id);
                self.app.window_event(event_loop, window_id, event);
            },
            WindowEvent::Destroyed => {
                self.registry.remove(window_id);
                self.app.window_event(event_loop, window_id, event);
            },
            event => self.app.window_event(event_loop, window_id, event),
        }
        self.flush();
    }

    fn device_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        device_id: Option<DeviceId>,
        event: DeviceEvent,
    ) {
        self.app.device_event(event_loop, device_id, event);
        self.flush();
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.app.about_to_wait(event_loop);
        self.flush();
    }

    fn suspended(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.app.suspended(event_loop);
        self.flush();
    }

    fn destroy_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.app.destroy_surfaces(event_loop);
        self.flush();
    }

    fn memory_warning(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.app.memory_warning(event_loop);
        self.flush();
    }

    fn text_input(&mut self, window_id: WindowId, f: &mut dyn FnMut(&mut dyn TextInputClient)) {
        self.app.text_input(window_id, f)
    }

    fn macos_handler(&mut self) -> Option<&mut dyn ApplicationHandlerExtMacOS> {
        self.app.macos_handler()
    }
}

#[cfg(test)]
mod tests {
    use windo_core::text_input::text_input_client::{
        Purpose, Selection, SimpleDocument, UpdateSink,
    };

    use super::*;

    #[test]
    fn requests_enable_update_and_disable() {
        let mut d = SimpleDocument::new("ab");
        d.set_selection(Selection::caret(1));
        let first = ime_request_data(&mut d);

        // Disabled, nothing wanted.
        assert_eq!(plan_requests(None, false, None), (false, None));
        // Enable carries the initial state.
        let (disable, request) = plan_requests(None, false, Some(&first));
        assert!(!disable);
        let Some(ImeRequest::Enable(enable)) = request else {
            panic!("expected enable, got {request:?}");
        };
        assert_eq!(enable.request_data(), &first);
        assert!(enable.capabilities().surrounding_text());
        assert!(enable.capabilities().cursor_area());
        assert!(enable.capabilities().hint_and_purpose());

        // Unchanged: nothing is sent.
        assert_eq!(plan_requests(Some(&first), false, Some(&first)), (false, None));
        // Changed: an update.
        apply_ime_event(&mut d, &Ime::Commit("日".to_owned()));
        let second = ime_request_data(&mut d);
        assert_ne!(first, second);
        assert_eq!(
            plan_requests(Some(&first), false, Some(&second)),
            (false, Some(ImeRequest::Update(second.clone())))
        );
        // Reset: disable, then enable again.
        let (disable, request) = plan_requests(Some(&first), true, Some(&second));
        assert!(disable);
        assert!(matches!(request, Some(ImeRequest::Enable(_))));
        // No longer wanted.
        assert_eq!(plan_requests(Some(&second), false, None), (true, None));
    }

    struct App(Option<SimpleDocument>);

    impl ApplicationHandler for App {
        fn can_create_surfaces(&mut self, _: &dyn ActiveEventLoop) {}

        fn window_event(&mut self, _: &dyn ActiveEventLoop, _: WindowId, _: WindowEvent) {}

        fn text_input(&mut self, _: WindowId, f: &mut dyn FnMut(&mut dyn TextInputClient)) {
            if let Some(document) = &mut self.0 {
                f(document);
            }
        }
    }

    const ID: WindowId = WindowId::from_raw(1);

    fn setup() -> (TextInputRegistry, Arc<WindowTextInput>, Arc<Mutex<Vec<&'static str>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let registry = TextInputRegistry::default();
        let window = registry.register(ID, {
            let requests = requests.clone();
            move |request| {
                lock(&requests).push(match request {
                    ImeRequest::Enable(_) => "enable",
                    ImeRequest::Update(_) => "update",
                    ImeRequest::Disable => "disable",
                    _ => "other",
                });
                Ok(())
            }
        });
        (registry, window, requests)
    }

    fn take(requests: &Mutex<Vec<&'static str>>) -> Vec<&'static str> {
        std::mem::take(&mut *lock(requests))
    }

    /// A document that reports to the window.
    fn document(window: &Arc<WindowTextInput>, text: &str) -> SimpleDocument {
        let mut document = SimpleDocument::new(text);
        let window = window.clone();
        document.set_update_sink(UpdateSink::new(move |update| window.text_input_changed(update)));
        document
    }

    #[test]
    fn input_method_follows_the_document() {
        let (registry, window, requests) = setup();
        let mut app = App(None);
        registry.flush(&mut app);
        assert!(take(&requests).is_empty());

        // The application is only asked for its document when something was reported.
        app.0 = Some(document(&window, "abc"));
        registry.flush(&mut app);
        assert!(take(&requests).is_empty());
        window.text_input_changed(TextInputUpdate::Reset);
        registry.flush(&mut app);
        assert_eq!(take(&requests), ["enable"]);

        app.0.as_mut().unwrap().set_selection(Selection::caret(1));
        registry.flush(&mut app);
        assert_eq!(take(&requests), ["update"]);
        window.text_input_changed(TextInputUpdate::LayoutChanged);
        registry.flush(&mut app);
        assert!(take(&requests).is_empty(), "nothing moved");

        window.text_input_changed(TextInputUpdate::Reset);
        registry.flush(&mut app);
        assert_eq!(take(&requests), ["disable", "enable"]);

        app.0 = None;
        window.text_input_changed(TextInputUpdate::Reset);
        registry.flush(&mut app);
        assert_eq!(take(&requests), ["disable"]);
    }

    #[test]
    fn a_new_window_can_have_a_document() {
        let (registry, window, requests) = setup();
        registry.flush(&mut App(Some(document(&window, ""))));
        assert_eq!(take(&requests), ["enable"]);
    }

    #[test]
    fn window_focus_turns_text_input_on_and_off() {
        let (registry, window, requests) = setup();
        let mut app = App(None);
        registry.flush(&mut app);
        for (document, expected) in
            [(Some(document(&window, "")), vec!["enable"]), (None, vec!["disable"])]
        {
            registry.focus_changed(&mut app, ID);
            app.0 = document;
            registry.flush(&mut app);
            assert_eq!(take(&requests), expected);
        }
    }

    #[test]
    fn a_refused_preedit_resets_the_input_method() {
        let (registry, window, requests) = setup();
        let mut document = document(&window, "ab");
        document.traits.read_only = true;
        let mut app = App(Some(document));
        registry.flush(&mut app);
        take(&requests);
        registry.apply(&mut app, ID, &Ime::Preedit("ni".to_owned(), None));
        registry.flush(&mut app);
        assert_eq!(take(&requests), ["disable", "enable"]);
        let document = app.0.unwrap();
        assert_eq!((document.as_str(), document.composition()), ("ab", None));
        assert_eq!(document.selection(), Selection::caret(2));
    }

    #[test]
    fn ime_events_edit_the_document() {
        let (registry, window, requests) = setup();
        let commit = Ime::Commit("hi".to_owned());
        assert!(!registry.apply(&mut App(None), ID, &commit));
        window.text_input_changed(TextInputUpdate::Reset);

        let mut app = App(Some(document(&window, "")));
        registry.flush(&mut app);
        take(&requests);
        assert!(registry.apply(&mut app, ID, &commit));
        registry.flush(&mut app);
        assert_eq!(take(&requests), ["update"]);
        assert_eq!(app.0.as_ref().unwrap().as_str(), "hi");

        // What the application reported before the edit is not lost to it.
        app.0.as_mut().unwrap().set_selection(Selection::caret(0));
        assert!(registry.apply(&mut app, ID, &commit));
        assert_eq!(app.0.as_ref().unwrap().as_str(), "hihi");
        registry.flush(&mut app);
        assert_eq!(take(&requests), ["update"]);

        // After a reset, the edit was for another document.
        window.text_input_changed(TextInputUpdate::Reset);
        assert!(registry.apply(&mut app, ID, &commit));
        assert_eq!(app.0.as_ref().unwrap().as_str(), "hihi");
        registry.flush(&mut app);
        assert_eq!(take(&requests), ["disable", "enable"]);
    }

    fn preedit(text: &str) -> Ime {
        Ime::Preedit(text.to_owned(), None)
    }

    /// A queue of a backend.
    #[derive(Default)]
    struct Queue(Vec<(ImeSession, Ime)>);

    impl Queue {
        fn push(&mut self, registry: &TextInputRegistry, event: Ime) {
            self.0.push((registry.session(ID), event));
        }

        fn deliver(&mut self, registry: &TextInputRegistry, app: &mut App) {
            for (session, event) in self.0.drain(..) {
                if registry.session(ID) == session {
                    registry.apply(app, ID, &event);
                }
                registry.flush(app);
            }
        }
    }

    #[test]
    fn events_for_the_last_document_do_not_reach_the_next() {
        // Wayland delivers the echoes of its requests before what the compositor sent earlier.
        for echoes_first in [true, false] {
            // The application can switch before the queue is delivered, also without the input
            // method having been told.
            for flushed in [true, false] {
                let (registry, window, requests) = setup();
                let mut app = App(Some(document(&window, "A")));
                registry.flush(&mut app);

                let (mut input, mut echoes) = (Queue::default(), Queue::default());
                for event in [
                    Ime::Enabled,
                    preedit("xy"),
                    Ime::Commit("x".to_owned()),
                    Ime::DeleteSurrounding { before_bytes: 1, after_bytes: 0 },
                    preedit(""),
                    Ime::Disabled,
                ] {
                    input.push(&registry, event);
                }
                let mut next = document(&window, "B");
                next.set_composing_text("ni", None);
                app.0 = Some(next);
                window.text_input_changed(TextInputUpdate::Reset);
                if flushed {
                    registry.flush(&mut app);
                    assert_eq!(take(&requests), ["enable", "disable", "enable"]);
                    echoes.push(&registry, Ime::Disabled);
                    echoes.push(&registry, Ime::Enabled);
                }
                let queues = if echoes_first {
                    [&mut echoes, &mut input]
                } else {
                    [&mut input, &mut echoes]
                };
                for queue in queues {
                    queue.deliver(&registry, &mut app);
                }
                let field = app.0.as_ref().unwrap();
                assert_eq!((field.as_str(), field.composition()), ("Bni", Some(1..3)));

                input.push(&registry, Ime::Commit("你".to_owned()));
                input.deliver(&registry, &mut app);
                assert_eq!(app.0.unwrap().as_str(), "B你");
            }
        }
    }

    #[test]
    fn a_composition_is_finished_when_the_window_loses_focus() {
        let (registry, window, _) = setup();
        let mut app = App(Some(document(&window, "")));
        registry.flush(&mut app);
        registry.apply(&mut app, ID, &preedit("ni"));
        registry.focus_changed(&mut app, ID);
        let field = app.0.take().unwrap();
        registry.flush(&mut app);
        assert_eq!((field.as_str(), field.composition()), ("ni", None));
    }

    #[test]
    fn an_input_method_that_the_application_enabled_is_taken_over() {
        let registry = TextInputRegistry::default();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let window = registry.register(ID, {
            let (requests, enabled) = (requests.clone(), Mutex::new(true));
            move |request| {
                let enable = matches!(request, ImeRequest::Enable(_));
                lock(&requests).push(if enable { "enable" } else { "disable" });
                if enable && *lock(&enabled) {
                    return Err(ImeRequestError::AlreadyEnabled);
                }
                *lock(&enabled) = enable;
                Ok(())
            }
        });
        let mut app = App(Some(document(&window, "")));
        registry.flush(&mut app);
        assert_eq!(take(&requests), ["enable", "disable", "enable"]);
        for event in [Ime::Disabled, Ime::Enabled, Ime::Commit("a".to_owned())] {
            assert!(registry.apply(&mut app, ID, &event));
        }
        assert_eq!(app.0.unwrap().as_str(), "a");
    }

    #[test]
    fn a_refused_edit_is_told_to_the_input_method() {
        let (registry, window, requests) = setup();
        let mut app = App(Some(document(&window, "")));
        registry.flush(&mut app);
        registry.apply(&mut app, ID, &preedit("ni"));
        registry.flush(&mut app);
        take(&requests);

        app.0.as_mut().unwrap().traits.read_only = true;
        registry.apply(&mut app, ID, &preedit("nih"));
        registry.flush(&mut app);
        assert_eq!(take(&requests), ["disable", "enable"]);
        let field = app.0.as_ref().unwrap();
        assert_eq!((field.as_str(), field.composition()), ("ni", None));

        // Nothing is different, but the input method thinks so.
        registry.apply(&mut app, ID, &Ime::Enabled);
        registry.apply(&mut app, ID, &Ime::Commit("x".to_owned()));
        registry.flush(&mut app);
        assert_eq!(take(&requests), ["update"]);
    }

    #[test]
    fn a_password_is_not_sent() {
        let mut document = SimpleDocument::new("hunter2");
        document.set_selection(Selection::new(0, 3));
        assert_eq!(ime_request_data(&mut document).surrounding_text.unwrap().text(), "hunter2");
        for purpose in [Purpose::Password, Purpose::Pin] {
            document.traits.purpose = purpose;
            assert_eq!(ime_request_data(&mut document).surrounding_text.unwrap().text(), "");
        }
    }

    #[test]
    fn ending_a_composition_resets_the_input_method() {
        let preedit = Ime::Preedit("ni".to_owned(), None);
        let run = |registry: TextInputRegistry, window: Arc<WindowTextInput>| {
            let mut app = App(Some(document(&window, "ab")));
            registry.flush(&mut app);
            registry.apply(&mut app, ID, &preedit);
            registry.flush(&mut app);
            app.0.as_mut().unwrap().finish_composition();
            registry.flush(&mut app);
            // Nothing is composed any more, so this is an edit like any other.
            app.0.as_mut().unwrap().replace(0..1, "");
            registry.flush(&mut app);
        };

        let (registry, window, requests) = setup();
        run(registry, window);
        assert_eq!(take(&requests), ["enable", "update", "disable", "enable", "update"]);

        let registry = TextInputRegistry::default();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let window = registry.register_with_reset(
            ID,
            {
                let requests = requests.clone();
                move |request| {
                    let name =
                        if let ImeRequest::Enable(_) = request { "enable" } else { "update" };
                    lock(&requests).push(name);
                    Ok(())
                }
            },
            {
                let requests = requests.clone();
                move || lock(&requests).push("reset")
            },
        );
        run(registry, window);
        // The surrounding text differs once the preedit is part of it.
        assert_eq!(take(&requests), ["enable", "update", "reset", "update", "update"]);
    }

    #[test]
    fn a_document_that_was_refused_is_not_offered_again() {
        let registry = TextInputRegistry::default();
        let tried = Arc::new(Mutex::new(0));
        let window = registry.register(ID, {
            let tried = tried.clone();
            move |_| {
                *lock(&tried) += 1;
                Err(ImeRequestError::NotSupported)
            }
        });
        let mut app = App(Some(document(&window, "ab")));
        registry.flush(&mut app);
        app.0.as_mut().unwrap().set_selection(Selection::caret(0));
        registry.flush(&mut app);
        assert_eq!(*lock(&tried), 1);
        // Another one is.
        window.text_input_changed(TextInputUpdate::Reset);
        registry.flush(&mut app);
        assert_eq!(*lock(&tried), 2);
    }

    #[test]
    fn requests_of_the_application_are_ignored_for_a_document() {
        let (registry, window, requests) = setup();
        window.request_ime_update(ImeRequest::Disable).unwrap();
        assert_eq!(take(&requests), ["disable"]);

        registry.flush(&mut App(Some(SimpleDocument::new(""))));
        assert_eq!(take(&requests), ["enable"]);
        window.request_ime_update(ImeRequest::Disable).unwrap();
        assert!(take(&requests).is_empty());
    }

    #[test]
    fn dropped_windows_are_forgotten() {
        let (registry, window, _) = setup();
        drop(window);
        assert!(registry.windows().is_empty());
    }
}
