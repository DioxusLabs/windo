//! The extension of winit's `ApplicationHandler` that `windo` runs.
//!
//! This crate only holds the [`Handler`] trait, so that winit backends can accept one without
//! depending on `windo`, which depends on them. Applications use it through `windo`.

use text_input_client::{KeyboardRequest, KeyboardState, TextInputClient};
use winit_core::application::ApplicationHandler;
use winit_core::application::macos::ApplicationHandlerExtMacOS;
use winit_core::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit_core::event_loop::ActiveEventLoop;
use winit_core::window::{Window, WindowId};

/// An [`ApplicationHandler`] with the functionality that winit's own trait has no place for.
///
/// Every method here has a default, so an implementation opts in to what it uses. `winit-core`
/// is not modified to carry this trait: it is run through `windo`.
pub trait Handler: ApplicationHandler {
    /// The document that has keyboard focus in `window`, if any.
    ///
    /// Text input is on for as long as this returns a document: the input method is enabled
    /// and, where there is one, the on-screen keyboard is shown. Return `None` when no text
    /// field has focus.
    ///
    /// The system reads and edits it between handler callbacks, always on the event loop's
    /// thread, and learns of changes made by the application from
    /// [`TextInputClient::take_update`], which it calls after every handler callback. When
    /// focus moves to another text field, so that this returns a different document, that
    /// document reports [`TextInputUpdate::Reset`](text_input_client::TextInputUpdate::Reset).
    ///
    /// Geometry it reports must be in the window's surface coordinates, in physical pixels.
    fn text_input(&mut self, window: WindowId) -> Option<&mut dyn TextInputClient> {
        let _ = window;
        None
    }

    /// What the application asks of the on-screen keyboard of `window`, if anything.
    ///
    /// The keyboard is shown when [`text_input`](Self::text_input) starts returning a document
    /// and hidden when it stops, so most applications need not implement this. It is for
    /// dismissing the keyboard while the document keeps focus ([`KeyboardRequest::Hide`]) and
    /// for bringing it back ([`KeyboardRequest::Show`]), for example when the user taps the
    /// field after closing the keyboard: the system does not show it again by itself.
    ///
    /// This is called after every handler callback until it returns `None`, so record a
    /// request where it arises and return each one once. Requests are no-ops where there is
    /// no on-screen keyboard to control.
    fn take_keyboard_request(&mut self, window: WindowId) -> Option<KeyboardRequest> {
        let _ = window;
        None
    }

    /// The on-screen keyboard of `window` appeared or went away, whether the application or
    /// the user caused it.
    ///
    /// This is also called while the keyboard stays visible, when its size and with it
    /// [`KeyboardState::occluded`] changes: on rotation, or when the keyboard grows a
    /// suggestion bar or is undocked.
    ///
    /// [`KeyboardState::occluded`] is in the window's surface coordinates, in physical pixels.
    /// An application that scrolls its document out from under the keyboard reports that as
    /// [`TextInputUpdate::LayoutChanged`](text_input_client::TextInputUpdate::LayoutChanged),
    /// as for any other scroll.
    ///
    /// Only backends that know about the keyboard call this.
    fn keyboard_visibility_changed(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        window: WindowId,
        keyboard: KeyboardState,
    ) {
        let _ = (event_loop, window, keyboard);
    }

    /// The window with the given id.
    ///
    /// The application owns its windows, and winit offers no way to look one up, so this is
    /// how `windo` makes requests of a window. An application that returns a
    /// [`text_input`](Self::text_input) has to implement it: without the window the input
    /// method cannot be enabled.
    fn window(&self, window: WindowId) -> Option<&dyn Window> {
        let _ = window;
        None
    }
}

/// An ordinary [`ApplicationHandler`] as a [`Handler`] that uses none of the extensions.
#[derive(Clone, Copy, Debug, Default)]
pub struct Plain<A>(pub A);

impl<A: ApplicationHandler> Handler for Plain<A> {}

macro_rules! forward_application_handler {
    ($($inner:tt)+) => {
        fn new_events(&mut self, event_loop: &dyn ActiveEventLoop, cause: StartCause) {
            self.$($inner)+.new_events(event_loop, cause);
        }
        fn resumed(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.$($inner)+.resumed(event_loop);
        }
        fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.$($inner)+.can_create_surfaces(event_loop);
        }
        fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.$($inner)+.proxy_wake_up(event_loop);
        }
        fn window_event(
            &mut self,
            event_loop: &dyn ActiveEventLoop,
            window_id: WindowId,
            event: WindowEvent,
        ) {
            self.$($inner)+.window_event(event_loop, window_id, event);
        }
        fn device_event(
            &mut self,
            event_loop: &dyn ActiveEventLoop,
            device_id: Option<DeviceId>,
            event: DeviceEvent,
        ) {
            self.$($inner)+.device_event(event_loop, device_id, event);
        }
        fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.$($inner)+.about_to_wait(event_loop);
        }
        fn suspended(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.$($inner)+.suspended(event_loop);
        }
        fn destroy_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.$($inner)+.destroy_surfaces(event_loop);
        }
        fn memory_warning(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.$($inner)+.memory_warning(event_loop);
        }
        fn macos_handler(&mut self) -> Option<&mut dyn ApplicationHandlerExtMacOS> {
            self.$($inner)+.macos_handler()
        }
    };
}

impl<A: ApplicationHandler> ApplicationHandler for Plain<A> {
    forward_application_handler!(0);
}

macro_rules! forward_handler {
    ($ty:ty) => {
        impl<H: Handler + ?Sized> Handler for $ty {
            fn text_input(&mut self, window: WindowId) -> Option<&mut dyn TextInputClient> {
                (**self).text_input(window)
            }

            fn take_keyboard_request(&mut self, window: WindowId) -> Option<KeyboardRequest> {
                (**self).take_keyboard_request(window)
            }

            fn keyboard_visibility_changed(
                &mut self,
                event_loop: &dyn ActiveEventLoop,
                window: WindowId,
                keyboard: KeyboardState,
            ) {
                (**self).keyboard_visibility_changed(event_loop, window, keyboard);
            }

            fn window(&self, window: WindowId) -> Option<&dyn Window> {
                (**self).window(window)
            }
        }
    };
}

forward_handler!(Box<H>);
forward_handler!(&mut H);
