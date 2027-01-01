//! Text input through a document that the application owns.
//!
//! The [`Ime`](crate::event::Ime) interface is push-model: the system sends
//! [`Ime`](crate::event::Ime) events and the application tells it about the caret through
//! [`Window::request_ime_update`]. Here the application instead returns a [`TextInputClient`] from
//! [`ApplicationHandler::text_input`], which the system reads and edits. Text input is on for as
//! long as `text_input` returns a document. The application tells the system when the document
//! changes with [`Window::send_ime_update`], usually by giving the document an [`UpdateSink`] that
//! calls it, and does not call `request_ime_update`.
//!
//! An application that returns no document gets `Ime` events as before.
//!
//! The on-screen keyboard follows the document. An application can dismiss and show it while the
//! document keeps focus with [`Window::hide_keyboard`] and [`Window::show_keyboard`], and is told
//! where it is by [`ApplicationHandler::keyboard_visibility_changed`].
//!
//! On macOS the system reads and edits the document directly. The other backends with an input
//! method interface translate between the two models. The translation is also available as plain
//! functions ([`apply_ime_event`], [`ime_request_data`], [`action_for_key`], [`apply_key_event`]).
//!
//! ## Platform-specific
//!
//! - **macOS:** a key that the input method used, which includes the keys that type text, edits the
//!   document and is not reported as a `KeyboardInput` event. Other keys are.
//! - **Android / iOS:** there is no interface to the on-screen keyboard other than enabling the
//!   input method, so `hide_keyboard` and `show_keyboard` disable and enable it. These backends
//!   send typed text as `KeyboardInput` events and no `Ime` events, so the application has to apply
//!   it itself, for example with [`apply_key_event`].
//! - **Web / Orbital:** Unsupported.
//! - `keyboard_visibility_changed` is not called by any backend yet.
//!
//! [`ApplicationHandler::text_input`]: crate::application::ApplicationHandler::text_input
//! [`ApplicationHandler::keyboard_visibility_changed`]: crate::application::ApplicationHandler::keyboard_visibility_changed
//! [`Window::hide_keyboard`]: crate::window::Window::hide_keyboard
//! [`Window::request_ime_update`]: crate::window::Window::request_ime_update
//! [`Window::send_ime_update`]: crate::window::Window::send_ime_update
//! [`Window::show_keyboard`]: crate::window::Window::show_keyboard

mod key;
mod translate;

pub use key::{action_for_key, apply_key_event};
pub use text_input_client::{self, KeyboardState, TextInputClient, TextInputUpdate, UpdateSink};
pub use translate::{
    apply_ime_event, cursor_area, hint_and_purpose, ime_request_data, surrounding_text,
};

#[cfg(test)]
mod tests;
