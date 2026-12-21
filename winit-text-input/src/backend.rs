//! What a winit backend uses to support [`TextInputHandler`].
//!
//! Applications do not need anything from this module.
//!
//! A backend whose platform has a push-model input method interface (X11, Wayland) adds an
//! entry point that takes a `Box<dyn TextInputHandler>`, wraps it in a [`Driver`] and runs that
//! as an ordinary `ApplicationHandler`. The `Driver` applies the backend's own `Ime` events to
//! the application's document and sends the document's state back through the backend's
//! [`ImeBackend`] implementation. Requests made through
//! [`WindowTextInputExt`](crate::WindowTextInputExt) reach the backend through the function it
//! registered with [`register_window_dispatch`], which normally stores them in a [`Requests`]
//! shared between the backend's windows and its event loop.
//!
//! A backend whose platform reads the document itself (Android, AppKit, UIKit, TSF) does not
//! use [`Driver`]: its entry point keeps the `Box<dyn TextInputHandler>` and calls
//! [`TextInputHandler::text_input`] from the platform's callbacks.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use text_input_client::TextInputUpdate;
use winit_core::application::ApplicationHandler;
use winit_core::application::macos::ApplicationHandlerExtMacOS;
use winit_core::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit_core::event_loop::ActiveEventLoop;
use winit_core::window::{
    ImeCapabilities, ImeEnableRequest, ImeRequest, ImeRequestData, ImeRequestError, WindowId,
};

use crate::TextInputHandler;
use crate::translate::{apply_ime_event, ime_request_data};
pub use crate::window_ext::register_window_dispatch;

/// A request made through [`WindowTextInputExt`](crate::WindowTextInputExt).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// `start_text_input`.
    Start,
    /// `stop_text_input`.
    Stop,
    /// `text_input_changed`.
    Changed(TextInputUpdate),
}

/// What the application asked for, for one window, since the [`Driver`] last looked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pending {
    /// Show (`true`) or hide (`false`) the input method.
    pub(crate) active: Option<bool>,
    /// The document, its layout or its traits changed.
    pub(crate) changed: bool,
    /// The input method's own state is stale and has to be discarded.
    pub(crate) reset: bool,
}

impl Pending {
    fn push(&mut self, request: &Request) {
        match request {
            Request::Start => {
                // Moving between fields: whatever the input method was composing is not ours.
                self.reset |= self.active != Some(false);
                self.active = Some(true);
            },
            Request::Stop => self.active = Some(false),
            Request::Changed(update) => {
                self.changed = true;
                self.reset |= matches!(update, TextInputUpdate::Reset);
            },
        }
    }
}

/// The requests that are waiting for the current handler callback to return.
///
/// Clones share the same queue.
#[derive(Clone, Debug, Default)]
pub struct Requests(Arc<Mutex<HashMap<WindowId, Pending>>>);

impl Requests {
    /// Record a request for `window`.
    pub fn push(&self, window: WindowId, request: &Request) {
        self.0.lock().unwrap().entry(window).or_default().push(request);
    }

    /// Take everything that was recorded.
    pub fn take(&self) -> Vec<(WindowId, Pending)> {
        self.0.lock().unwrap().drain().collect()
    }

    /// Drop what was recorded for `window`.
    pub fn forget(&self, window: WindowId) {
        self.0.lock().unwrap().remove(&window);
    }
}

/// How a [`Driver`] reaches the input method.
pub trait ImeBackend<H: ?Sized> {
    /// The queue that [`WindowTextInputExt`](crate::WindowTextInputExt) requests arrive in.
    fn requests(&self) -> &Requests;

    /// `Window::request_ime_update` for the window with the given id.
    fn request_ime_update(
        &self,
        handler: &H,
        event_loop: &dyn ActiveEventLoop,
        window: WindowId,
        request: ImeRequest,
    ) -> Result<(), ImeRequestError>;
}

#[derive(Debug, Default)]
struct WindowState {
    /// The application asked for text input.
    active: bool,
    /// What the input method was last told, if it is enabled.
    sent: Option<ImeRequestData>,
    /// The backend refused to enable the input method.
    unsupported: bool,
}

/// Drives a [`TextInputHandler`] from `Ime` events.
///
/// `Ime` events for a window with a [`text_input`](TextInputHandler::text_input) are applied to
/// it and not passed on; everything else is passed through unchanged. After every callback the
/// input method is told what changed in the document.
#[derive(Debug)]
pub struct Driver<H, B> {
    handler: H,
    backend: B,
    windows: HashMap<WindowId, WindowState>,
}

impl<H: TextInputHandler, B: ImeBackend<H>> Driver<H, B> {
    pub fn new(handler: H, backend: B) -> Self {
        Self { handler, backend, windows: HashMap::new() }
    }

    pub fn handler(&self) -> &H {
        &self.handler
    }

    pub fn handler_mut(&mut self) -> &mut H {
        &mut self.handler
    }

    pub fn into_handler(self) -> H {
        self.handler
    }

    /// Carry out what the application asked for through `WindowTextInputExt`.
    fn flush(&mut self, event_loop: &dyn ActiveEventLoop) {
        for (id, pending) in self.backend.requests().take() {
            self.sync(event_loop, id, pending);
        }
    }

    fn sync(&mut self, event_loop: &dyn ActiveEventLoop, id: WindowId, pending: Pending) {
        let state = self.windows.entry(id).or_default();
        if let Some(active) = pending.active {
            state.active = active;
        }
        if state.unsupported || (!state.active && state.sent.is_none()) {
            return;
        }
        let data = match self.handler.text_input(id) {
            Some(client) if state.active => Some(ime_request_data(client)),
            _ => None,
        };
        let (disable, request) = plan_requests(state.sent.as_ref(), pending.reset, data.as_ref());
        if disable {
            let _ =
                self.backend.request_ime_update(&self.handler, event_loop, id, ImeRequest::Disable);
            state.sent = None;
        }
        if let Some(request) = request {
            match self.backend.request_ime_update(&self.handler, event_loop, id, request) {
                Ok(()) => state.sent = data,
                Err(_) if state.sent.is_none() => state.unsupported = true,
                Err(_) => {},
            }
        }
    }
}

/// The requests that bring an input method that was last told `sent` (`None`: it is disabled)
/// to `data` (`None`: it should be disabled): whether to disable it, and what to send after.
pub(crate) fn plan_requests(
    sent: Option<&ImeRequestData>,
    reset: bool,
    data: Option<&ImeRequestData>,
) -> (bool, Option<ImeRequest>) {
    // Disabling is also the only way winit has to make an input method drop its state.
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

impl<H: TextInputHandler, B: ImeBackend<H>> ApplicationHandler for Driver<H, B> {
    fn new_events(&mut self, event_loop: &dyn ActiveEventLoop, cause: StartCause) {
        self.handler.new_events(event_loop, cause);
        self.flush(event_loop);
    }

    fn resumed(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.resumed(event_loop);
        self.flush(event_loop);
    }

    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.can_create_surfaces(event_loop);
        self.flush(event_loop);
    }

    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.proxy_wake_up(event_loop);
        self.flush(event_loop);
    }

    fn window_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::Ime(ime) => match self.handler.text_input(window_id) {
                Some(client) => {
                    if let Some(update) = apply_ime_event(client, &ime) {
                        self.handler.text_input_edited(event_loop, window_id, update);
                        // The caret moved: the candidate window has to follow it.
                        self.sync(event_loop, window_id, Pending::default());
                    }
                },
                None => {
                    self.handler.window_event(event_loop, window_id, WindowEvent::Ime(ime));
                },
            },
            WindowEvent::Destroyed => {
                self.handler.window_event(event_loop, window_id, event);
                self.windows.remove(&window_id);
                self.backend.requests().forget(window_id);
            },
            event => self.handler.window_event(event_loop, window_id, event),
        }
        self.flush(event_loop);
    }

    fn device_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        device_id: Option<DeviceId>,
        event: DeviceEvent,
    ) {
        self.handler.device_event(event_loop, device_id, event);
        self.flush(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.about_to_wait(event_loop);
        self.flush(event_loop);
    }

    fn suspended(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.suspended(event_loop);
        self.flush(event_loop);
    }

    fn destroy_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.destroy_surfaces(event_loop);
        self.flush(event_loop);
    }

    fn memory_warning(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.memory_warning(event_loop);
        self.flush(event_loop);
    }

    fn macos_handler(&mut self) -> Option<&mut dyn ApplicationHandlerExtMacOS> {
        self.handler.macos_handler()
    }
}
