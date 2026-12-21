//! Extensions to winit that work with an unmodified `winit-core`.
//!
//! An application implements [`Handler`], which extends winit's
//! [`ApplicationHandler`](winit_core::application::ApplicationHandler) with methods that all
//! have defaults, and runs it with [`run_app`]. An ordinary `ApplicationHandler` runs the same
//! way as [`Plain(app)`](Plain). What is there to opt in to:
//!
//! - [`text_input`]: text input through a document that the application owns.
//!
//! What the system asks of the application goes through the handler. What the application
//! tells the system goes through [`Window`], which extends winit's
//! [`Window`](winit_core::window::Window) the same way; [`create_window`] creates one.
//!
//! `Box<dyn ApplicationHandler>` cannot be downcast and `winit-core` has no hook for a handler
//! like this, so `windo` sits between the application and the backend instead:
//!
//! - Where winit's own events and requests are enough to implement an extension, [`App`] wraps the
//!   `Handler` in an ordinary `ApplicationHandler`. This works on every backend, including
//!   unmodified ones, and with every way of running one (`run_app`, `run_app_on_demand`,
//!   `pump_app_events`). `windo` reaches the application's windows through [`Handler::window`], and
//!   finds what they were asked in the [`WindowAdapter`] that [`create_window`] returns.
//! - Where the platform has to call the handler itself (for text input: AppKit, UIKit, Android,
//!   TSF), the backend has its own entry point taking a `Box<dyn Handler>`, and [`run_app`] calls
//!   it. `winit-appkit` and `winit-win32` have one (`EventLoop::run_handler`); the others use
//!   [`App`] for now.
//!
//! ```no_run
//! use windo::Handler;
//! use windo::text_input::TextInputClient;
//! use winit_core::application::ApplicationHandler;
//! use winit_core::event::WindowEvent;
//! use winit_core::event_loop::{ActiveEventLoop, EventLoopProvider};
//! use winit_core::window::WindowId;
//!
//! struct MyApp {
//!     // field: MyTextField,
//! }
//!
//! impl ApplicationHandler for MyApp {
//!     fn can_create_surfaces(&mut self, _event_loop: &dyn ActiveEventLoop) {}
//!
//!     fn window_event(&mut self, _: &dyn ActiveEventLoop, _: WindowId, _: WindowEvent) {}
//! }
//!
//! impl Handler for MyApp {
//!     fn text_input(&mut self, _window: WindowId) -> Option<&mut dyn TextInputClient> {
//!         // Some(&mut self.field)
//!         None
//!     }
//! }
//!
//! // With the `winit` crate: `windo::run_app(EventLoop::new()?.into_backend(), ...)`.
//! fn run(event_loop: Box<dyn EventLoopProvider>) -> Result<(), Box<dyn std::error::Error>> {
//!     windo::run_app(event_loop, Box::new(MyApp {}))?;
//!     Ok(())
//! }
//! ```

mod app;
pub mod text_input;
mod window;

pub use app::App;
pub use windo_core::{Handler, Plain, Window};
pub use window::{WindowAdapter, create_window};
use winit_core::error::EventLoopError;
use winit_core::event_loop::EventLoopProvider;

/// Run the application on the event loop, like `EventLoopProvider::run_app`.
///
/// `event_loop` is what `winit::event_loop::EventLoop::into_backend` returns, or a backend's own
/// event loop.
pub fn run_app(
    event_loop: Box<dyn EventLoopProvider>,
    app: Box<dyn Handler>,
) -> Result<(), EventLoopError> {
    // A backend that takes the handler directly is tried first.
    #[cfg(target_os = "macos")]
    let event_loop = match event_loop.cast::<winit_appkit::EventLoop>() {
        Ok(event_loop) => return (*event_loop).run_handler(app),
        Err(event_loop) => event_loop,
    };

    // Without the system's text input, `App` applies `WindowEvent::Ime` (IMM32) to the document.
    #[cfg(target_os = "windows")]
    let event_loop = match event_loop.cast::<winit_win32::EventLoop>() {
        Ok(event_loop) if event_loop.has_text_input() => return (*event_loop).run_handler(app),
        Ok(event_loop) => event_loop as Box<dyn EventLoopProvider>,
        Err(event_loop) => event_loop,
    };

    event_loop.run_app(Box::new(App::new(app)))
}
