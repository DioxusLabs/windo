//! Support for `winit_text_input::TextInputHandler`.

use winit_core::event_loop::ActiveEventLoop as CoreActiveEventLoop;
use winit_core::window::{ImeRequest, ImeRequestError, Window as CoreWindow, WindowId};
use winit_text_input::backend::{ImeBackend, Request, Requests, register_window_dispatch};

use crate::{ActiveEventLoop, Window};

/// Make `WindowTextInputExt` requests on X11 windows go to their event loop.
pub(crate) fn register() {
    register_window_dispatch(dispatch);
}

fn dispatch(window: &dyn CoreWindow, request: &Request) -> bool {
    let Some(window) = window.cast_ref::<Window>() else {
        return false;
    };
    window.text_input_requests.push(window.id(), request);
    true
}

#[derive(Debug)]
pub(crate) struct Backend(pub(crate) Requests);

impl<H: ?Sized> ImeBackend<H> for Backend {
    fn requests(&self) -> &Requests {
        &self.0
    }

    fn request_ime_update(
        &self,
        _handler: &H,
        event_loop: &dyn CoreActiveEventLoop,
        window: WindowId,
        request: ImeRequest,
    ) -> Result<(), ImeRequestError> {
        let event_loop =
            event_loop.cast_ref::<ActiveEventLoop>().ok_or(ImeRequestError::NotSupported)?;
        let window = event_loop.windows.borrow().get(&window).and_then(|window| window.upgrade());
        window.ok_or(ImeRequestError::NotSupported)?.request_ime_update(request)
    }
}
