//! Text input through a document that the application owns.
//!
//! This is an alternative to handling [`WindowEvent::Ime`](crate::event::WindowEvent::Ime) and
//! calling [`Window::request_ime_update`](crate::window::Window::request_ime_update) by hand.
//! The application implements [`TextInputClient`] for its text field (or uses an implementation
//! that its text layout library provides), returns it from [`TextInputHandler::text_input`], and
//! runs the event loop with [`EventLoopExtTextInput::run_text_input_app`]. The system then reads
//! and edits the document directly, and the application reports its own changes through
//! [`WindowTextInputExt`].
//!
//! ```no_run
//! use winit::application::ApplicationHandler;
//! use winit::event::WindowEvent;
//! use winit::event_loop::{ActiveEventLoop, EventLoop};
//! use winit::text_input::{EventLoopExtTextInput, TextInputClient, TextInputHandler};
//! use winit::window::WindowId;
//!
//! struct App {
//!     // field: MyTextField,
//! }
//!
//! impl ApplicationHandler for App {
//!     fn can_create_surfaces(&mut self, _event_loop: &dyn ActiveEventLoop) {}
//!
//!     fn window_event(&mut self, _: &dyn ActiveEventLoop, _: WindowId, _: WindowEvent) {}
//! }
//!
//! impl TextInputHandler for App {
//!     fn text_input(&mut self, _window: WindowId) -> Option<&mut dyn TextInputClient> {
//!         // Some(&mut self.field)
//!         None
//!     }
//! }
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let event_loop = EventLoop::new()?;
//!     event_loop.run_text_input_app(Box::new(App {}))?;
//!     Ok(())
//! }
//! ```

use winit_core::error::EventLoopError;
#[doc(inline)]
pub use winit_text_input::*;

use crate::event_loop::EventLoop;

/// Running a [`TextInputHandler`].
pub trait EventLoopExtTextInput {
    /// Run the application with text input going through its [`TextInputClient`].
    ///
    /// Otherwise the same as [`EventLoop::run_app`].
    ///
    /// ## Platform-specific
    ///
    /// - **X11 / Wayland:** The backend applies its input method events to the document and reports
    ///   the document's state to the input method.
    /// - **Other backends, and backends from outside winit:** The handler is wrapped in
    ///   [`TextInputApp`], which does the same from the backend's
    ///   [`WindowEvent::Ime`](crate::event::WindowEvent::Ime) events and needs
    ///   [`TextInputHandler::window`] to be implemented.
    fn run_text_input_app(self, app: Box<dyn TextInputHandler>) -> Result<(), EventLoopError>;
}

impl EventLoopExtTextInput for EventLoop {
    fn run_text_input_app(self, app: Box<dyn TextInputHandler>) -> Result<(), EventLoopError> {
        let backend = self.into_backend();
        #[cfg(x11_platform)]
        let backend = match backend.cast::<winit_x11::EventLoop>() {
            Ok(event_loop) => return event_loop.run_text_input_app(app),
            Err(backend) => backend,
        };
        #[cfg(wayland_platform)]
        let backend = match backend.cast::<winit_wayland::EventLoop>() {
            Ok(event_loop) => return event_loop.run_text_input_app(app),
            Err(backend) => backend,
        };
        backend.run_app(Box::new(TextInputApp::new(app)))
    }
}
