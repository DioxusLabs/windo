use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use android_view::ViewHandle;
use android_view::ndk::native_window::NativeWindow;
use dpi::{PhysicalInsets, PhysicalPosition, PhysicalSize, Position, Size};
use windo_core::cursor::Cursor;
use windo_core::error::{NotSupportedError, RequestError};
use windo_core::monitor::{Fullscreen, MonitorHandle as CoreMonitorHandle};
use windo_core::text_input::TextInputUpdate;
use windo_core::window::{
    self, CursorGrabMode, ImeCapabilities, ImePurpose, ImeRequest, ImeRequestError,
    ResizeDirection, SafeAreaRegions, Theme, Window as CoreWindow, WindowButtons, WindowId,
    WindowLevel,
};

use crate::text_input::Reports;

/// Allocates the ID of a view's window: unique in the process and never reused, as one process
/// can host several views, each with its own event loop.
fn next_window_id() -> WindowId {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    WindowId::from_raw(NEXT.fetch_add(1, Ordering::Relaxed))
}

/// State shared between the view peer (UI thread) and `Window` / `EventLoopProxy` handles, which
/// windo requires to be `Send + Sync`.
#[derive(Debug)]
pub(crate) struct Shared {
    /// A view is a single window.
    pub(crate) id: WindowId,
    pub(crate) view: ViewHandle,
    pub(crate) state: Mutex<State>,
    /// Set by `EventLoopProxy::wake_up`.
    pub(crate) proxy_wake_up: AtomicBool,
}

#[derive(Debug)]
pub(crate) struct State {
    pub(crate) native_window: Option<NativeWindow>,
    pub(crate) surface_size: PhysicalSize<u32>,
    pub(crate) scale_factor: f64,
    pub(crate) theme: Option<Theme>,
    pub(crate) has_focus: bool,
    pub(crate) ime_capabilities: Option<ImeCapabilities>,
    /// The application has a text input document, which the input method works on.
    pub(crate) text_input_active: bool,
    pub(crate) text_input: Reports,
    pub(crate) requests: Requests,
    /// Whether the peer is currently inside a view callback. If so, it drains `requests` when the
    /// callback finishes, and no explicit wake-up is needed.
    pub(crate) dispatching: bool,
}

/// App -> system requests made through `Window`.
///
/// These are never executed directly: `Window` methods can be called from any thread, and even
/// on the UI thread they are usually called from inside a `ViewPeer` callback, where calling a
/// Java method that synchronously calls back into the view (e.g. `showSoftInput`) would
/// re-enter the peer. Instead they are queued here and executed by the peer on the UI thread,
/// after the current callback (if any) has released the peer.
#[derive(Debug, Default)]
pub(crate) struct Requests {
    pub(crate) redraw: bool,
    /// `Some(true)`: show the soft keyboard. `Some(false)`: hide it.
    pub(crate) soft_input: Option<bool>,
    /// The last of `Window::show_keyboard` (`true`) and `hide_keyboard` (`false`).
    pub(crate) keyboard: Option<bool>,
}

impl State {
    pub(crate) fn text_input_changed(&mut self, update: TextInputUpdate) {
        if update == TextInputUpdate::Reset {
            // What was asked of the keyboard before was for the other document.
            self.requests.keyboard = None;
        }
        self.text_input.push(update);
    }
}

impl Shared {
    pub(crate) fn new(view: ViewHandle, scale_factor: f64, theme: Option<Theme>) -> Self {
        Self {
            id: next_window_id(),
            view,
            state: Mutex::new(State {
                native_window: None,
                surface_size: PhysicalSize::new(0, 0),
                scale_factor,
                theme,
                has_focus: false,
                ime_capabilities: None,
                text_input_active: false,
                text_input: Reports::new(),
                requests: Requests::default(),
                dispatching: false,
            }),
            proxy_wake_up: AtomicBool::new(false),
        }
    }

    /// Queues a request for the peer, waking the UI thread up if necessary.
    pub(crate) fn request(&self, f: impl FnOnce(&mut State)) {
        let mut state = self.state.lock().unwrap();
        f(&mut state);
        let dispatching = state.dispatching;
        drop(state);
        if !dispatching {
            self.view.wake_up();
        }
    }

    pub(crate) fn wake_up_proxy(&self) {
        // Only schedule a wake-up when the flag changes.
        if !self.proxy_wake_up.swap(true, Ordering::AcqRel) {
            self.view.wake_up();
        }
    }
}

#[derive(Debug)]
pub struct Window {
    pub(crate) shared: Arc<Shared>,
}

impl rwh_06::HasDisplayHandle for Window {
    fn display_handle(&self) -> Result<rwh_06::DisplayHandle<'_>, rwh_06::HandleError> {
        Ok(rwh_06::DisplayHandle::android())
    }
}

impl rwh_06::HasWindowHandle for Window {
    fn window_handle(&self) -> Result<rwh_06::WindowHandle<'_>, rwh_06::HandleError> {
        let state = self.shared.state.lock().unwrap();
        let Some(native_window) = state.native_window.as_ref() else {
            tracing::error!(
                "Cannot get the native window: the view has no surface. Only call this between \
                 `can_create_surfaces` and `destroy_surfaces`."
            );
            return Err(rwh_06::HandleError::Unavailable);
        };
        let raw = rwh_06::AndroidNdkWindowHandle::new(native_window.ptr().cast());
        // SAFETY: the `ANativeWindow` is kept alive by `Shared` until `destroy_surfaces` has
        // returned, which is the same guarantee `windo-android` gives.
        Ok(unsafe { rwh_06::WindowHandle::borrow_raw(raw.into()) })
    }
}

impl CoreWindow for Window {
    fn window_type(&self) -> window::WindowType {
        window::WindowType::Window
    }

    fn id(&self) -> WindowId {
        self.shared.id
    }

    fn primary_monitor(&self) -> Option<CoreMonitorHandle> {
        None
    }

    fn available_monitors(&self) -> Box<dyn Iterator<Item = CoreMonitorHandle>> {
        Box::new(std::iter::empty())
    }

    fn current_monitor(&self) -> Option<CoreMonitorHandle> {
        None
    }

    fn scale_factor(&self) -> f64 {
        self.shared.state.lock().unwrap().scale_factor
    }

    fn request_redraw(&self) {
        self.shared.request(|state| state.requests.redraw = true);
    }

    fn pre_present_notify(&self) {}

    fn surface_position(&self) -> PhysicalPosition<i32> {
        (0, 0).into()
    }

    fn outer_position(&self) -> Result<PhysicalPosition<i32>, RequestError> {
        Err(NotSupportedError::new("outer_position is not supported").into())
    }

    fn set_outer_position(&self, _position: Position) {}

    fn surface_size(&self) -> PhysicalSize<u32> {
        self.shared.state.lock().unwrap().surface_size
    }

    fn request_surface_size(&self, _size: Size) -> Option<PhysicalSize<u32>> {
        Some(self.surface_size())
    }

    fn outer_size(&self) -> PhysicalSize<u32> {
        self.surface_size()
    }

    fn safe_area(&self, _regions: SafeAreaRegions) -> PhysicalInsets<u32> {
        // TODO: `View.getRootWindowInsets`.
        PhysicalInsets::new(0, 0, 0, 0)
    }

    fn set_min_surface_size(&self, _: Option<Size>) {}

    fn set_max_surface_size(&self, _: Option<Size>) {}

    fn surface_resize_increments(&self) -> Option<PhysicalSize<u32>> {
        None
    }

    fn set_surface_resize_increments(&self, _increments: Option<Size>) {}

    fn set_title(&self, _title: &str) {}

    fn set_transparent(&self, _transparent: bool) {}

    fn set_blur(&self, _blur: bool) {}

    fn set_visible(&self, _visibility: bool) {}

    fn is_visible(&self) -> Option<bool> {
        None
    }

    fn set_resizable(&self, _resizeable: bool) {}

    fn is_resizable(&self) -> bool {
        false
    }

    fn set_enabled_buttons(&self, _buttons: WindowButtons) {}

    fn enabled_buttons(&self) -> WindowButtons {
        WindowButtons::all()
    }

    fn set_minimized(&self, _minimized: bool) {}

    fn is_minimized(&self) -> Option<bool> {
        None
    }

    fn set_maximized(&self, _maximized: bool) {}

    fn is_maximized(&self) -> bool {
        false
    }

    fn set_fullscreen(&self, _monitor: Option<Fullscreen>) {}

    fn fullscreen(&self) -> Option<Fullscreen> {
        None
    }

    fn set_decorations(&self, _decorations: bool) {}

    fn is_decorated(&self) -> bool {
        false
    }

    fn set_window_level(&self, _level: WindowLevel) {}

    fn set_window_icon(&self, _window_icon: Option<windo_core::icon::Icon>) {}

    fn set_ime_cursor_area(&self, _position: Position, _size: Size) {}

    // Like `windo-android`, this only shows and hides the soft keyboard, and text arrives as key
    // events. Text input through the input method is `ApplicationHandler::text_input()`.
    fn request_ime_update(&self, request: ImeRequest) -> Result<(), ImeRequestError> {
        let mut state = self.shared.state.lock().unwrap();
        // The input method's state is that of the application's text input document.
        if state.text_input_active {
            return Ok(());
        }
        let soft_input = match request {
            ImeRequest::Enable(enable) => {
                let (capabilities, _) = enable.into_raw();
                if state.ime_capabilities.is_some() {
                    return Err(ImeRequestError::AlreadyEnabled);
                }
                state.ime_capabilities = Some(capabilities);
                true
            },
            ImeRequest::Update(_) => {
                if state.ime_capabilities.is_none() {
                    return Err(ImeRequestError::NotEnabled);
                }
                return Ok(());
            },
            ImeRequest::Disable => {
                state.ime_capabilities = None;
                false
            },
            _ => return Err(ImeRequestError::NotSupported),
        };
        drop(state);
        self.shared.request(|state| state.requests.soft_input = Some(soft_input));
        Ok(())
    }

    fn ime_capabilities(&self) -> Option<ImeCapabilities> {
        self.shared.state.lock().unwrap().ime_capabilities
    }

    // These only queue what they are asked, like every other request of the window. The peer acts
    // on it after the handler callback that is running.
    fn show_keyboard(&self) {
        self.shared.request(|state| state.requests.keyboard = Some(true));
    }

    fn hide_keyboard(&self) {
        self.shared.request(|state| state.requests.keyboard = Some(false));
    }

    fn text_input_changed(&self, update: TextInputUpdate) {
        self.shared.request(|state| state.text_input_changed(update));
    }

    fn set_ime_purpose(&self, _purpose: ImePurpose) {}

    fn focus_window(&self) {}

    fn request_user_attention(&self, _request_type: Option<window::UserAttentionType>) {}

    fn set_cursor(&self, _: Cursor) {}

    fn set_cursor_position(&self, _: Position) -> Result<(), RequestError> {
        Err(NotSupportedError::new("set_cursor_position is not supported").into())
    }

    fn set_cursor_grab(&self, _: CursorGrabMode) -> Result<(), RequestError> {
        Err(NotSupportedError::new("set_cursor_grab is not supported").into())
    }

    fn set_cursor_visible(&self, _: bool) {}

    fn drag_window(&self) -> Result<(), RequestError> {
        Err(NotSupportedError::new("drag_window is not supported").into())
    }

    fn drag_resize_window(&self, _direction: ResizeDirection) -> Result<(), RequestError> {
        Err(NotSupportedError::new("drag_resize_window is not supported").into())
    }

    fn show_window_menu(&self, _position: Position) {}

    fn set_cursor_hittest(&self, _hittest: bool) -> Result<(), RequestError> {
        Err(NotSupportedError::new("set_cursor_hittest is not supported").into())
    }

    fn set_theme(&self, _theme: Option<Theme>) {}

    fn theme(&self) -> Option<Theme> {
        self.shared.state.lock().unwrap().theme
    }

    fn set_content_protected(&self, _protected: bool) {}

    fn has_focus(&self) -> bool {
        self.shared.state.lock().unwrap().has_focus
    }

    fn title(&self) -> String {
        String::new()
    }

    fn reset_dead_keys(&self) {}

    fn rwh_06_display_handle(&self) -> &dyn rwh_06::HasDisplayHandle {
        self
    }

    fn rwh_06_window_handle(&self) -> &dyn rwh_06::HasWindowHandle {
        self
    }
}
