//! The wrapper that runs a [`Handler`] as an ordinary `ApplicationHandler`.

use std::collections::HashMap;

use text_input_client::TextInputUpdate;
use windo_core::Handler;
use winit_core::application::ApplicationHandler;
use winit_core::application::macos::ApplicationHandlerExtMacOS;
use winit_core::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit_core::event_loop::ActiveEventLoop;
use winit_core::window::{
    ImeCapabilities, ImeEnableRequest, ImeRequest, ImeRequestData, ImeRequestError,
    Window as WinitWindow, WindowId,
};

use crate::text_input::{apply_ime_event, ime_request_data};
use crate::window::WindowAdapter;

/// The window with the given id, if it is one that records what it is asked.
///
/// The application owns its windows, so the handler has to provide it.
fn adapter<H: Handler>(handler: &H, window: WindowId) -> Option<&WindowAdapter> {
    let window: &dyn WinitWindow = handler.window(window)?;
    window.cast_ref()
}

/// `Window::request_ime_update` for the window with the given id.
fn request_ime_update<H: Handler>(
    handler: &H,
    window: WindowId,
    request: ImeRequest,
) -> Result<(), ImeRequestError> {
    match adapter(handler, window) {
        // Not through the adapter, which ignores the application's requests.
        Some(window) => window.inner().request_ime_update(request),
        None => Err(ImeRequestError::NotSupported),
    }
}

#[derive(Debug, Default)]
struct WindowState {
    /// What the input method was last told, if it is enabled.
    sent: Option<ImeRequestData>,
    /// The backend refused to enable the input method.
    unsupported: bool,
    /// The application dismissed the on-screen keyboard of the focused document.
    keyboard_hidden: bool,
}

/// Whether enabling the input method is what shows the on-screen keyboard, which makes
/// disabling it the only way winit has to dismiss the keyboard. Elsewhere there is no keyboard
/// to control, and the input method stays enabled.
const IME_IS_KEYBOARD: bool = cfg!(any(target_os = "android", target_os = "ios"));

/// Runs a [`Handler`] on any winit backend, as an ordinary [`ApplicationHandler`].
///
/// Pass it to any of winit's ways of running an application: `EventLoop::run_app`,
/// `run_app_on_demand` or `pump_app_events`. Prefer [`run_app`](crate::run_app) where that is
/// enough, since it also covers backends that take the handler directly.
///
/// For the input method to be enabled, the handler has to implement [`Handler::window`] and
/// the window has to come from [`create_window`](crate::create_window).
///
/// `Ime` events for a window with a [`text_input`](Handler::text_input) are applied to it and
/// not passed on; everything else is passed through unchanged. After every callback the input
/// method is told what the window heard through
/// [`Window::send_ime_update`](crate::Window::send_ime_update) in the meantime.
///
/// winit has no interface to the on-screen keyboard other than enabling the input method. So
/// [`Window::hide_keyboard`](crate::Window::hide_keyboard) and
/// [`show_keyboard`](crate::Window::show_keyboard) disable and enable the input method on
/// Android and iOS and do nothing elsewhere, and [`Handler::keyboard_visibility_changed`] is
/// never called.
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

    /// Take what the window was told changed in its document: whether anything did, and
    /// whether the document was reset.
    fn take_updates(&self, id: WindowId) -> (bool, bool) {
        let (mut changed, mut reset) = (false, false);
        if let Some(window) = adapter(&self.handler, id) {
            let mut pending = window.pending();
            while let Some(update) = pending.updates.pop() {
                changed = true;
                reset |= matches!(update, TextInputUpdate::Reset);
            }
        }
        (changed, reset)
    }

    /// Tell the input method of every window what the application changed.
    fn flush(&mut self) {
        let windows: Vec<WindowId> = self.windows.keys().copied().collect();
        for id in windows {
            let (changed, reset) = self.take_updates(id);
            let keyboard = adapter(&self.handler, id).and_then(|w| w.pending().keyboard.take());
            if IME_IS_KEYBOARD
                && let Some(shown) = keyboard
                && let Some(state) = self.windows.get_mut(&id)
            {
                state.keyboard_hidden = !shown;
            }
            self.sync(id, changed, reset);
        }
    }

    /// Bring the input method of a window in line with its document.
    ///
    /// `changed` says that the document may differ from what the input method was last told;
    /// without it only the document appearing or going away is acted on.
    fn sync(&mut self, id: WindowId, changed: bool, reset: bool) {
        let state = self.windows.entry(id).or_default();
        if state.unsupported {
            return;
        }
        let data = match self.handler.text_input(id) {
            Some(_) if state.keyboard_hidden && state.sent.is_none() => return,
            Some(_) if state.keyboard_hidden => None,
            Some(_) if !changed && state.sent.is_some() => return,
            Some(client) => Some(ime_request_data(client)),
            None => {
                // The next document to get focus shows the keyboard again.
                state.keyboard_hidden = false;
                if state.sent.is_none() {
                    return;
                }
                None
            },
        };
        let (disable, request) = plan_requests(state.sent.as_ref(), reset, data.as_ref());
        if disable {
            let _ = request_ime_update(&self.handler, id, ImeRequest::Disable);
            state.sent = None;
        }
        if let Some(request) = request {
            match request_ime_update(&self.handler, id, request) {
                Ok(()) => state.sent = data,
                Err(_) if state.sent.is_none() => state.unsupported = true,
                Err(_) => {},
            }
        }
        if let Some(window) = adapter(&self.handler, id) {
            window.pending().driven = state.sent.is_some();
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
        self.flush();
    }

    fn resumed(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.resumed(event_loop);
        self.flush();
    }

    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.can_create_surfaces(event_loop);
        self.flush();
    }

    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.proxy_wake_up(event_loop);
        self.flush();
    }

    fn window_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        // Every window is heard of here before it can take text input.
        self.windows.entry(window_id).or_default();
        match event {
            WindowEvent::Ime(ime) => match self.handler.text_input(window_id) {
                Some(client) => {
                    if apply_ime_event(client, &ime).is_some() {
                        // The input method made these changes, so it is not told about them.
                        self.take_updates(window_id);
                        // The caret moved: the candidate window has to follow it.
                        self.sync(window_id, true, false);
                    }
                },
                None => {
                    self.handler.window_event(event_loop, window_id, WindowEvent::Ime(ime));
                },
            },
            WindowEvent::Destroyed => {
                self.handler.window_event(event_loop, window_id, event);
                self.windows.remove(&window_id);
            },
            event => self.handler.window_event(event_loop, window_id, event),
        }
        self.flush();
    }

    fn device_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        device_id: Option<DeviceId>,
        event: DeviceEvent,
    ) {
        self.handler.device_event(event_loop, device_id, event);
        self.flush();
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.about_to_wait(event_loop);
        self.flush();
    }

    fn suspended(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.suspended(event_loop);
        self.flush();
    }

    fn destroy_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.destroy_surfaces(event_loop);
        self.flush();
    }

    fn memory_warning(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handler.memory_warning(event_loop);
        self.flush();
    }

    fn macos_handler(&mut self) -> Option<&mut dyn ApplicationHandlerExtMacOS> {
        self.handler.macos_handler()
    }
}
