//! Text input through a document that the application owns.
//!
//! winit's own IME interface is push-model: the system sends [`Ime`](winit_core::event::Ime)
//! events and the application tells it about the caret through
//! [`Window::request_ime_update`](winit_core::window::Window::request_ime_update). Here the
//! application instead returns a [`TextInputClient`] from
//! [`Handler::text_input`](crate::Handler::text_input), which the system reads and edits, and
//! which reports the application's own changes from [`TextInputClient::take_update`]. Nothing
//! is called on the window: text input is on for as long as `text_input` returns a document.
//!
//! On backends with a push-model interface (X11 and Wayland, and for now every other backend)
//! [`App`](crate::App) translates between the two, and needs
//! [`Handler::window`](crate::Handler::window) to reach the window. The translation itself
//! is available as plain functions ([`apply_ime_event`], [`ime_request_data`],
//! [`action_for_key`], [`apply_key_event`]) for applications that would rather not use it.

mod key;
mod translate;

pub use key::{action_for_key, apply_key_event};
pub use text_input_client::{self, TextInputClient, TextInputUpdate};
pub use translate::{
    apply_ime_event, cursor_area, hint_and_purpose, ime_request_data, surrounding_text,
};

#[cfg(test)]
mod tests;
