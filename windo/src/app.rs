//! The wrapper that runs a [`Handler`] as an ordinary `ApplicationHandler`.

use std::collections::HashMap;

use text_input_client::TextInputUpdate;
use windo_core::Handler;
use winit_core::application::ApplicationHandler;
use winit_core::application::macos::ApplicationHandlerExtMacOS;
use winit_core::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit_core::event_loop::ActiveEventLoop;
use winit_core::window::{
    ImeCapabilities, ImeEnableRequest, ImeRequest, ImeRequestData, ImeRequestError, WindowId,
};

use crate::text_input::window_ext::{forget_requests, take_requests};
use crate::text_input::{apply_ime_event, ime_request_data};

/// A request made through [`WindowTextInputExt`](crate::text_input::WindowTextInputExt).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    /// `start_text_input`.
    Start,
    /// `stop_text_input`.
    Stop,
    /// `text_input_changed`.
    Changed(TextInputUpdate),
}

/// What the application asked for, for one window, since the [`App`] last looked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pending {
    /// Show (`true`) or hide (`false`) the input method.
    pub(crate) active: Option<bool>,
    /// The document, its layout or its traits changed.
    pub(crate) changed: bool,
    /// The input method's own state is stale and has to be discarded.
    pub(crate) reset: bool,
}

impl Pending {
    pub(crate) fn push(&mut self, request: &Request) {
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

/// `Window::request_ime_update` for the window with the given id.
///
/// Backends that `windo` supports look the window up themselves. On any other backend the
/// handler has to provide it.
fn request_ime_update<H: Handler>(
    handler: &H,
    event_loop: &dyn ActiveEventLoop,
    window: WindowId,
    request: ImeRequest,
) -> Result<(), ImeRequestError> {
    #[cfg(x11_platform)]
    if let Some(event_loop) = event_loop.cast_ref::<winit_x11::ActiveEventLoop>() {
        return event_loop.request_ime_update(window, request);
    }
    #[cfg(wayland_platform)]
    if let Some(event_loop) = event_loop.cast_ref::<winit_wayland::ActiveEventLoop>() {
        return event_loop.request_ime_update(window, request);
    }
    let _ = event_loop;
    match handler.window(window) {
        Some(window) => window.request_ime_update(request),
        None => Err(ImeRequestError::NotSupported),
    }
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

/// Runs a [`Handler`] on any winit backend, as an ordinary [`ApplicationHandler`].
///
/// Pass it to any of winit's ways of running an application: `EventLoop::run_app`,
/// `run_app_on_demand` or `pump_app_events`. Prefer [`run_app`](crate::run_app) where that is
/// enough, since it also covers backends that take the handler directly.
///
/// `Ime` events for a window with a [`text_input`](Handler::text_input) are applied to it and
/// not passed on; everything else is passed through unchanged. After every callback the input
/// method is told what changed in the document.
#[derive(Debug)]
pub struct App<H> {
    handler: H,
    windows: HashMap<WindowId, WindowState>,
}

impl<H: Handler> App<H> {
    pub fn new(handler: H) -> Self {
        Self { handler, windows: HashMap::new() }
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
        for (id, pending) in take_requests() {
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
            let _ = request_ime_update(&self.handler, event_loop, id, ImeRequest::Disable);
            state.sent = None;
        }
        if let Some(request) = request {
            match request_ime_update(&self.handler, event_loop, id, request) {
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

impl<H: Handler> ApplicationHandler for App<H> {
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
                forget_requests(window_id);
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
