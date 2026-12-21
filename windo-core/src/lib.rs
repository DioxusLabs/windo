//! The extension of winit's `ApplicationHandler` that `windo` runs.
//!
//! This crate only holds the [`Handler`] and [`Window`] traits, so that winit backends can accept
//! the one and implement the other without depending on `windo`, which depends on them.
//! Applications use them through `windo`.

use text_input_client::{KeyboardState, TextInputClient, TextInputUpdate};
use winit_core::application::ApplicationHandler;
use winit_core::application::macos::ApplicationHandlerExtMacOS;
use winit_core::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit_core::event_loop::ActiveEventLoop;
use winit_core::window::{Window as WinitWindow, WindowId};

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
    /// thread. It is told of changes to the document through
    /// [`Window::send_ime_update`]. When focus moves to another text field, so that this
    /// returns a different document, report [`TextInputUpdate::Reset`].
    ///
    /// Geometry it reports must be in the window's surface coordinates, in physical pixels.
    fn text_input(&mut self, window: WindowId) -> Option<&mut dyn TextInputClient> {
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
    /// A keyboard that is visible with no [`KeyboardState::occluded`] is shown without
    /// covering the window in a way the application should scroll or pad for. That is how a
    /// floating (undocked) keyboard is reported, whose position the platform does not give.
    ///
    /// [`KeyboardState::occluded`] is in the window's surface coordinates, in physical pixels.
    /// An application that scrolls its document out from under the keyboard reports that as
    /// [`TextInputUpdate::LayoutChanged`], as for any other scroll.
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
    /// how `windo` reaches a window on the backends that have no text input of their own. An
    /// application that returns a [`text_input`](Self::text_input) has to implement it:
    /// without the window the input method cannot be enabled.
    fn window(&self, window: WindowId) -> Option<&dyn Window> {
        let _ = window;
        None
    }
}

/// A winit [`Window`](WinitWindow) with the functionality that winit's own trait has no place
/// for.
///
/// `windo` creates these. The methods can be called at any time, from any thread and from
/// inside a handler callback: they only record what was asked. The system acts on it after
/// the handler callback that is running or, when called from elsewhere, after the next one.
pub trait Window: WinitWindow {
    /// Show the on-screen keyboard for the document that has focus.
    ///
    /// The keyboard is shown when [`Handler::text_input`] starts returning a document and
    /// hidden when it stops, so most applications need not call this. It is for bringing the
    /// keyboard back after [`hide_keyboard`](Self::hide_keyboard) or after the user closed
    /// it, for example when the user taps the field: the system does not show it again by
    /// itself. Without a focused document, and where there is no on-screen keyboard to
    /// control, this does nothing.
    fn show_keyboard(&self);

    /// Dismiss the on-screen keyboard while the document keeps focus and stays the target of
    /// text input.
    fn hide_keyboard(&self);

    /// Tell the system that the document returned by [`Handler::text_input`] for this window
    /// changed.
    ///
    /// Every change is to be reported, whoever made it; the system drops the reports of its
    /// own edits. A document usually does this by itself, through a
    /// [`text_input_client::UpdateSink`] that ends here.
    ///
    /// This is not winit's [`request_ime_update`](WinitWindow::request_ime_update), which
    /// carries the state itself (the text around the caret, the caret's rectangle, the
    /// purpose) and enables or disables the input method. This only says what changed: the
    /// system reads the new state from the document, and the input method is on for as long
    /// as [`Handler::text_input`] returns one.
    ///
    /// `request_ime_update` must not be called while [`Handler::text_input`] returns a
    /// document for this window: it would overwrite what the system knows of the document.
    /// On backends without text input of their own `windo` calls it for the application, and
    /// a call by the application is ignored for that time.
    fn send_ime_update(&self, update: TextInputUpdate);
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

impl rwh_06::HasDisplayHandle for dyn Window + '_ {
    fn display_handle(&self) -> Result<rwh_06::DisplayHandle<'_>, rwh_06::HandleError> {
        self.rwh_06_display_handle().display_handle()
    }
}

impl rwh_06::HasWindowHandle for dyn Window + '_ {
    fn window_handle(&self) -> Result<rwh_06::WindowHandle<'_>, rwh_06::HandleError> {
        self.rwh_06_window_handle().window_handle()
    }
}
