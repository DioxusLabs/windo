//! The extension of winit's `ApplicationHandler` that `windo` runs.
//!
//! This crate only holds the [`Handler`] trait, so that winit backends can accept one without
//! depending on `windo`, which depends on them. Applications use it through `windo`.

use text_input_client::{TextInputClient, TextInputUpdate};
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
    /// The system reads and edits it between handler callbacks, always on the event loop's
    /// thread. Geometry it reports must be in the window's surface coordinates, in physical
    /// pixels.
    fn text_input(&mut self, window: WindowId) -> Option<&mut dyn TextInputClient> {
        let _ = window;
        None
    }

    /// The system edited the document returned by [`text_input`](Self::text_input).
    ///
    /// This is where to request a redraw. The change must not be reported back to the system.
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
    /// The application owns its windows, and unmodified winit backends offer no way to look
    /// one up. `windo` calls this on backends that it has no direct support for, where it is
    /// needed to enable the input method. Supported backends never call it.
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
    };
}

forward_handler!(Box<H>);
forward_handler!(&mut H);
