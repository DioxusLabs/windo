//! The `ApplicationHandler` extension and the wrapper that implements it over stock winit.

use text_input_client::{TextInputClient, TextInputUpdate};
use winit_core::application::ApplicationHandler;
use winit_core::application::macos::ApplicationHandlerExtMacOS;
use winit_core::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit_core::event_loop::ActiveEventLoop;
use winit_core::window::{ImeRequest, ImeRequestError, Window, WindowId};

use crate::backend::{Driver, ImeBackend, Requests};
use crate::window_ext;

/// An [`ApplicationHandler`] that can take text input.
///
/// Run it with the text input entry point of the backend (`run_text_input_app`), which the
/// `winit` crate exposes as `EventLoopExtTextInput`. On a backend that has no such entry point,
/// wrap it in [`TextInputApp`] and run that as an ordinary `ApplicationHandler`.
pub trait TextInputHandler: ApplicationHandler {
    /// The document that has keyboard focus in `window`, if any.
    ///
    /// The system reads and edits it between handler callbacks, always on the event loop's
    /// thread. Geometry it reports must be in the window's surface coordinates, in physical
    /// pixels.
    fn text_input(&mut self, window: WindowId) -> Option<&mut dyn TextInputClient> {
        let _ = window;
        None
    }

    /// The system edited the document returned by [`text_input`](Self::text_input).
    ///
    /// This is where to request a redraw. The change must not be reported back through
    /// [`WindowTextInputExt::text_input_changed`](crate::WindowTextInputExt::text_input_changed).
    fn text_input_edited(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        window: WindowId,
        update: TextInputUpdate,
    ) {
        let _ = (event_loop, window, update);
    }

    /// The window with the given id.
    ///
    /// Only [`TextInputApp`] calls this, to reach `Window::request_ime_update`: the application
    /// owns its windows and stock winit offers no way to look one up. Without it the input
    /// method is never enabled there. Backends with a text input entry point look up their own
    /// windows and never call it.
    fn window(&self, window: WindowId) -> Option<&dyn Window> {
        let _ = window;
        None
    }
}

/// An [`ApplicationHandler`] without text input, as a [`TextInputHandler`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Plain<A>(pub A);

impl<A: ApplicationHandler> TextInputHandler for Plain<A> {}

macro_rules! forward_application_handler {
    () => {
        fn new_events(&mut self, event_loop: &dyn ActiveEventLoop, cause: StartCause) {
            self.0.new_events(event_loop, cause);
        }
        fn resumed(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.0.resumed(event_loop);
        }
        fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.0.can_create_surfaces(event_loop);
        }
        fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.0.proxy_wake_up(event_loop);
        }
        fn window_event(
            &mut self,
            event_loop: &dyn ActiveEventLoop,
            window_id: WindowId,
            event: WindowEvent,
        ) {
            self.0.window_event(event_loop, window_id, event);
        }
        fn device_event(
            &mut self,
            event_loop: &dyn ActiveEventLoop,
            device_id: Option<DeviceId>,
            event: DeviceEvent,
        ) {
            self.0.device_event(event_loop, device_id, event);
        }
        fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.0.about_to_wait(event_loop);
        }
        fn suspended(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.0.suspended(event_loop);
        }
        fn destroy_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.0.destroy_surfaces(event_loop);
        }
        fn memory_warning(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.0.memory_warning(event_loop);
        }
        fn macos_handler(&mut self) -> Option<&mut dyn ApplicationHandlerExtMacOS> {
            self.0.macos_handler()
        }
    };
}

/// Runs a [`TextInputHandler`] on a winit backend that has no text input entry point.
///
/// This is an ordinary [`ApplicationHandler`] for `EventLoop::run_app`. `Ime` events for a window
/// with a [`text_input`](TextInputHandler::text_input) are applied to it and not passed on;
/// everything else is passed through unchanged. It needs [`TextInputHandler::window`].
#[derive(Debug)]
pub struct TextInputApp<H>(Driver<H, Stock>);

/// Reaches windows through [`TextInputHandler::window`] and takes requests from a thread-local.
#[derive(Debug)]
struct Stock(Requests);

impl<H: TextInputHandler> ImeBackend<H> for Stock {
    fn requests(&self) -> &Requests {
        &self.0
    }

    fn request_ime_update(
        &self,
        handler: &H,
        _event_loop: &dyn ActiveEventLoop,
        window: WindowId,
        request: ImeRequest,
    ) -> Result<(), ImeRequestError> {
        match handler.window(window) {
            Some(window) => window.request_ime_update(request),
            None => Err(ImeRequestError::NotSupported),
        }
    }
}

impl<H: TextInputHandler> TextInputApp<H> {
    pub fn new(handler: H) -> Self {
        Self(Driver::new(handler, Stock(window_ext::stock_requests())))
    }

    pub fn handler(&self) -> &H {
        self.0.handler()
    }

    pub fn handler_mut(&mut self) -> &mut H {
        self.0.handler_mut()
    }

    pub fn into_handler(self) -> H {
        self.0.into_handler()
    }
}

impl<H: TextInputHandler> ApplicationHandler for TextInputApp<H> {
    forward_application_handler!();
}

impl<H: TextInputHandler + ?Sized> TextInputHandler for Box<H> {
    fn text_input(&mut self, window: WindowId) -> Option<&mut dyn TextInputClient> {
        (**self).text_input(window)
    }

    fn text_input_edited(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        window: WindowId,
        update: TextInputUpdate,
    ) {
        (**self).text_input_edited(event_loop, window, update);
    }

    fn window(&self, window: WindowId) -> Option<&dyn Window> {
        (**self).window(window)
    }
}

impl<A: ApplicationHandler> ApplicationHandler for Plain<A> {
    forward_application_handler!();
}
