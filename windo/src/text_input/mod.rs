//! Text input through a document that the application owns.
//!
//! The [`Ime`](windo_core::event::Ime) interface is push-model: the system sends
//! [`Ime`](windo_core::event::Ime) events and the application tells it about the caret through
//! [`Window::request_ime_update`](windo_core::window::Window::request_ime_update). Here the
//! application instead returns a [`TextInputClient`] from
//! [`Handler::text_input`](crate::Handler::text_input), which the system reads and edits.
//! Text input is on for as long as `text_input` returns a document. The application tells the
//! system when the document changes with
//! [`Window::send_ime_update`](crate::Window::send_ime_update), usually by giving the document
//! an [`UpdateSink`] that calls it, and does not call `request_ime_update`.
//!
//! The on-screen keyboard follows the document. An application can dismiss and show it while
//! the document keeps focus with [`Window::hide_keyboard`](crate::Window::hide_keyboard) and
//! [`Window::show_keyboard`](crate::Window::show_keyboard), and is told where it is by
//! [`Handler::keyboard_visibility_changed`](crate::Handler::keyboard_visibility_changed).
//!
//! On backends with a push-model interface (X11 and Wayland, and for now every other backend)
//! [`App`](crate::App) translates between the two, and needs
//! [`Handler::window`](crate::Handler::window) to reach the window, which has to come from
//! [`create_window`](crate::create_window). The translation itself
//! is available as plain functions ([`apply_ime_event`], [`ime_request_data`],
//! [`action_for_key`], [`apply_key_event`]) for applications that would rather not use it.

mod key;
mod translate;

pub use key::{action_for_key, apply_key_event};
pub use text_input_client::{self, KeyboardState, TextInputClient, TextInputUpdate, UpdateSink};
pub use translate::{
    apply_ime_event, cursor_area, hint_and_purpose, ime_request_data, surrounding_text,
};

#[cfg(test)]
mod tests;
