//! Application to system requests.

use std::cell::RefCell;
use std::sync::RwLock;

use text_input_client::TextInputUpdate;
use winit_core::window::Window;

use crate::backend::{Request, Requests};

thread_local! {
    // On a backend without text input support, requests are made through `&dyn Window`, which
    // cannot reach the `TextInputApp` wrapped around the application; they wait here until the
    // current handler callback returns. winit windows are only usable for this on the event
    // loop's thread.
    static STOCK: RefCell<Requests> = RefCell::default();
}

/// Backends with text input support, which take requests for their own windows.
static DISPATCH: RwLock<Vec<WindowDispatch>> = RwLock::new(Vec::new());

type WindowDispatch = fn(&dyn Window, &Request) -> bool;

pub(crate) fn stock_requests() -> Requests {
    STOCK.with_borrow(Requests::clone)
}

/// Make [`WindowTextInputExt`] requests on a backend's windows go to that backend.
///
/// `dispatch` returns whether the window was one of its own, in which case it took the request.
pub fn register_window_dispatch(dispatch: WindowDispatch) {
    let mut registered = DISPATCH.write().unwrap();
    if !registered.iter().any(|known| std::ptr::fn_addr_eq(*known, dispatch)) {
        registered.push(dispatch);
    }
}

fn request(window: &dyn Window, request: Request) {
    let handled = DISPATCH.read().unwrap().iter().any(|dispatch| dispatch(window, &request));
    if !handled {
        STOCK.with_borrow(|requests| requests.push(window.id(), &request));
    }
}

/// Text input requests from the application to the system.
///
/// These take effect when the current
/// [`ApplicationHandler`](winit_core::application::ApplicationHandler) callback returns, at
/// which point the document is read through
/// [`TextInputHandler::text_input`](crate::TextInputHandler::text_input). They must be called on
/// the event loop's thread, from an application run as a
/// [`TextInputHandler`](crate::TextInputHandler).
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
        request(self, Request::Start);
    }

    fn stop_text_input(&self) {
        request(self, Request::Stop);
    }

    fn text_input_changed(&self, update: TextInputUpdate) {
        request(self, Request::Changed(update));
    }
}
