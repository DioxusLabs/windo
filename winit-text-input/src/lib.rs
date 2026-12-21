//! Text input for winit applications through a [`TextInputClient`], without changes to
//! `winit-core`.
//!
//! winit's own IME interface is push-model: the system sends [`Ime`](winit_core::event::Ime)
//! events and the application tells it about the caret through
//! [`Window::request_ime_update`](winit_core::window::Window::request_ime_update). Here the
//! application instead hands out a document that the system reads and edits:
//!
//! - [`TextInputHandler`] extends
//!   [`ApplicationHandler`](winit_core::application::ApplicationHandler) with
//!   [`text_input`](TextInputHandler::text_input), which returns the focused document.
//! - [`WindowTextInputExt`] is how the application tells the system that it changed something
//!   itself, and shows or hides the input method.
//! - [`Plain`] wraps an ordinary `ApplicationHandler` that has no text input.
//!
//! `Box<dyn ApplicationHandler>` cannot be downcast, so a `TextInputHandler` is not run through
//! `EventLoopProvider::run_app`. There are two ways to run one:
//!
//! - A backend that supports it has an inherent `EventLoop::run_text_input_app` taking a `Box<dyn
//!   TextInputHandler>` (`winit-x11` and `winit-wayland` so far). The `winit` crate reaches these
//!   through `winit::text_input::EventLoopExtTextInput`. See [`backend`] for what a backend has to
//!   do.
//! - On any other backend, including entirely unmodified ones, [`TextInputApp`] wraps the handler
//!   in an ordinary `ApplicationHandler` that translates the backend's `Ime` events. It needs
//!   [`TextInputHandler::window`].
//!
//! The translation itself is available as plain functions ([`apply_ime_event`],
//! [`ime_request_data`], [`action_for_key`], [`apply_key_event`]) for applications that would
//! rather not use either.

pub mod backend;
mod handler;
mod key;
mod translate;
mod window_ext;

pub use handler::{Plain, TextInputApp, TextInputHandler};
pub use key::{action_for_key, apply_key_event};
pub use text_input_client::{self, TextInputClient, TextInputUpdate};
pub use translate::{
    apply_ime_event, cursor_area, hint_and_purpose, ime_request_data, surrounding_text,
};
pub use window_ext::WindowTextInputExt;

#[cfg(test)]
mod tests;
