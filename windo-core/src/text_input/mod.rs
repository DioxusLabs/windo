//! Text input through a document that the application owns.
//!
//! The [`Ime`](crate::event::Ime) interface is push-model: the system sends
//! [`Ime`](crate::event::Ime) events and the application tells it about the caret through
//! [`Window::request_ime_update`]. Here the application instead lends the system a
//! [`TextInputClient`] in [`ApplicationHandler::text_input`], which the system reads and edits.
//! Text input is on for as long as there is such a document. The application tells the system when
//! the document changes, or is a different one, with [`Window::text_input_changed`], usually by
//! giving the document an [`UpdateSink`] that calls it, and does not call `request_ime_update`.
//!
//! An application that has no document gets `Ime` events as before.
//!
//! The on-screen keyboard follows the document. An application can dismiss and show it while the
//! document keeps focus with [`Window::hide_keyboard`] and [`Window::show_keyboard`], and is told
//! of it with [`WindowEvent::KeyboardVisibilityChanged`].
//!
//! On macOS the system reads and edits the document directly, and on Web the browser edits a copy
//! that is kept equal to it. The other backends with an input method interface translate between
//! the two models. The translation is also available as plain functions ([`apply_ime_event`],
//! [`ime_request_data`], [`action_for_key`], [`apply_key_event`]).
//!
//! ## Platform-specific
//!
//! - **macOS:** a key that the input method used, which includes the keys that type text, edits the
//!   document and is not reported as a `KeyboardInput` event. Neither is one that the user's key
//!   bindings turn into a command that [`TextInputClient::perform_action`] accepts. Other keys are,
//!   including shortcuts with Command. Edits that the system makes while a handler callback is
//!   running are applied when it returns.
//! - **Android / iOS:** there is no interface to the on-screen keyboard other than enabling the
//!   input method, so `hide_keyboard` and `show_keyboard` disable and enable it. These backends
//!   send typed text as `KeyboardInput` events and no `Ime` events, so the application has to apply
//!   it itself, for example with [`apply_key_event`].
//! - **Web:** the copy is in an [`EditContext`] on the canvas or, in browsers without one, in a
//!   hidden `<textarea>` next to it that takes the focus. As on macOS, keys that type text are not
//!   reported as `KeyboardInput` events. Text input is off while the document is read-only. The
//!   copy of a [secret](text_input_client::TextInputTraits::is_secret) document only has the text
//!   being composed. The browser may only show the on-screen keyboard in response to the user
//!   touching the page.
//! - **Orbital:** Unsupported.
//!
//! [`EditContext`]: https://developer.mozilla.org/en-US/docs/Web/API/EditContext
//! [`ApplicationHandler::text_input`]: crate::application::ApplicationHandler::text_input
//! [`Window::hide_keyboard`]: crate::window::Window::hide_keyboard
//! [`Window::request_ime_update`]: crate::window::Window::request_ime_update
//! [`Window::text_input_changed`]: crate::window::Window::text_input_changed
//! [`Window::show_keyboard`]: crate::window::Window::show_keyboard
//! [`WindowEvent::KeyboardVisibilityChanged`]: crate::event::WindowEvent::KeyboardVisibilityChanged

use crate::application::ApplicationHandler;
use crate::window::WindowId;

mod key;
mod translate;

pub use key::{action_for_key, apply_key_event};
pub use text_input_client::{self, TextInputClient, TextInputUpdate, UpdateSink};
pub use translate::{
    apply_ime_event, cursor_area, hint_and_purpose, ime_request_data, surrounding_text,
};

/// Call `f` with the document that has focus in the window, if there is one, and return its result.
///
/// This is [`ApplicationHandler::text_input`] for a closure that returns something.
pub fn with_text_input<R>(
    app: &mut dyn ApplicationHandler,
    window_id: WindowId,
    f: impl FnOnce(&mut dyn TextInputClient) -> R,
) -> Option<R> {
    let mut f = Some(f);
    let mut result = None;
    app.text_input(window_id, &mut |client| {
        if let Some(f) = f.take() {
            result = Some(f(client));
        }
    });
    result
}

#[cfg(test)]
mod tests;
