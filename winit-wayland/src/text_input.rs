//! Support for `winit_text_input::TextInputHandler`.

use winit_core::event::{Ime, WindowEvent};
use winit_core::event_loop::ActiveEventLoop as CoreActiveEventLoop;
use winit_core::window::{ImeRequest, ImeRequestError, Window as CoreWindow, WindowId};
use winit_text_input::backend::{ImeBackend, Request, Requests, register_window_dispatch};

use crate::dialog::Dialog;
use crate::{ActiveEventLoop, Popup, Window};

/// Make `WindowTextInputExt` requests on Wayland windows go to their event loop.
pub(crate) fn register() {
    register_window_dispatch(dispatch);
}

fn dispatch(window: &dyn CoreWindow, request: &Request) -> bool {
    let common = if let Some(window) = window.cast_ref::<Window>() {
        &window.common
    } else if let Some(popup) = window.cast_ref::<Popup>() {
        &popup.common
    } else if let Some(dialog) = window.cast_ref::<Dialog>() {
        &dialog.common
    } else {
        return false;
    };
    common.handles.text_input_requests.push(common.window_id, request);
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
        let state = event_loop.state.borrow();
        let window_state =
            state.windows.borrow().get(&window).cloned().ok_or(ImeRequestError::NotSupported)?;
        let state_changed = window_state.lock().unwrap().request_ime_update(request)?;
        if let Some(allowed) = state_changed {
            let event = WindowEvent::Ime(if allowed { Ime::Enabled } else { Ime::Disabled });
            state.window_events_sink.lock().unwrap().push_window_event(event, window);
            event_loop.event_loop_awakener.ping();
        }
        Ok(())
    }
}
