//! Application to system requests.

use std::cell::RefCell;
use std::collections::HashMap;

use text_input_client::TextInputUpdate;
use winit_core::window::{Window, WindowId};

use crate::app::{Pending, Request};

thread_local! {
    // Requests are made through `&dyn Window`, which cannot reach the `App` wrapped around the
    // application; they wait here until the current handler callback returns.
    static PENDING: RefCell<HashMap<WindowId, Pending>> = RefCell::default();
}

pub(crate) fn take_requests() -> Vec<(WindowId, Pending)> {
    PENDING.with_borrow_mut(|pending| pending.drain().collect())
}

pub(crate) fn forget_requests(window: WindowId) {
    PENDING.with_borrow_mut(|pending| pending.remove(&window));
}

pub(crate) fn push_request(window: WindowId, request: &Request) {
    PENDING.with_borrow_mut(|pending| pending.entry(window).or_default().push(request));
}

/// Text input requests from the application to the system.
///
/// These take effect when the current
/// [`ApplicationHandler`](winit_core::application::ApplicationHandler) callback returns, at
/// which point the document is read through [`Handler::text_input`](crate::Handler::text_input).
/// They must be called on the event loop's thread, from an application run through
/// [`run_app`](crate::run_app) or [`App`](crate::App).
pub trait WindowTextInputExt {
    /// Start text input to the client that `text_input` returns for this window: enable the
    /// input method and, where there is one, show the on-screen keyboard.
    ///
    /// Call this when a text field gains focus, and again when focus moves from one text field
    /// to another.
    fn start_text_input(&self);

    /// Stop text input: disable the input method and hide the on-screen keyboard.
    fn stop_text_input(&self);

    /// Tell the system that the application changed the document, its selection, its layout or
    /// its traits by itself.
    ///
    /// Changes made by the system through the `TextInputClient` must not be reported.
    fn text_input_changed(&self, update: TextInputUpdate);
}

impl WindowTextInputExt for dyn Window + '_ {
    fn start_text_input(&self) {
        push_request(self.id(), &Request::Start);
    }

    fn stop_text_input(&self) {
        push_request(self.id(), &Request::Stop);
    }

    fn text_input_changed(&self, update: TextInputUpdate) {
        push_request(self.id(), &Request::Changed(update));
    }
}
