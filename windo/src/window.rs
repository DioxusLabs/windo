//! The window that `windo` hands out: a winit window that also is a [`Window`].

use std::sync::{Mutex, MutexGuard};

use dpi::{PhysicalInsets, PhysicalPosition, PhysicalSize, Position, Size};
use text_input_client::{TextInputUpdate, UpdateQueue};
use windo_core::Window;
use winit_core::cursor::Cursor;
use winit_core::error::{CreateWindowError, RequestError};
use winit_core::event_loop::ActiveEventLoop;
use winit_core::icon::Icon;
use winit_core::monitor::{Fullscreen, MonitorHandle};
use winit_core::window::{
    CursorGrabMode, ImeCapabilities, ImeRequest, ImeRequestError, ResizeDirection, Theme,
    UserAttentionType, Window as WinitWindow, WindowAttributes, WindowButtons, WindowId,
    WindowLevel, WindowPositioner, WindowType,
};

/// Create a window, like `ActiveEventLoop::create_window`, that is a [`Window`].
///
/// This works on every backend. What it returns is a [`WindowAdapter`].
pub fn create_window(
    event_loop: &dyn ActiveEventLoop,
    attributes: WindowAttributes,
) -> Result<Box<dyn Window>, CreateWindowError> {
    Ok(Box::new(WindowAdapter::new(event_loop.create_window(attributes)?)))
}

/// What a window was asked through [`Window`] and the system has not acted on yet.
#[derive(Debug, Default)]
pub(crate) struct Pending {
    pub(crate) updates: UpdateQueue,
    /// The last of `show_keyboard` (`true`) and `hide_keyboard` (`false`).
    pub(crate) keyboard: Option<bool>,
    /// [`App`](crate::App) has enabled the input method for a document.
    pub(crate) driven: bool,
}

/// A winit window as a [`Window`], on any backend.
///
/// It behaves as the window it wraps, which [`inner`](Self::inner) returns for what needs the
/// backend's own window type. What it is asked through [`Window`] it records, for
/// [`App`](crate::App) to act on after the handler callback that is running; a window of a
/// backend that implements [`Window`] itself is asked as well.
///
/// While [`App`](crate::App) drives the input method for a document,
/// [`request_ime_update`](WinitWindow::request_ime_update) on this window does nothing and
/// returns `Ok`: the input method's state is the document's.
///
/// To [`App`](crate::App), a window that is not a `WindowAdapter` has no text input.
#[derive(Debug)]
pub struct WindowAdapter {
    window: Box<dyn WinitWindow>,
    pending: Mutex<Pending>,
}

impl WindowAdapter {
    pub fn new(window: Box<dyn WinitWindow>) -> Self {
        Self { window, pending: Mutex::default() }
    }

    /// The window as the backend created it.
    pub fn inner(&self) -> &dyn WinitWindow {
        &*self.window
    }

    pub fn into_inner(self) -> Box<dyn WinitWindow> {
        self.window
    }

    pub(crate) fn pending(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The wrapped window, if its backend implements [`Window`] itself.
    fn native(&self) -> Option<&dyn Window> {
        #[cfg(target_os = "macos")]
        if let Some(window) = winit_appkit::windo_window(&*self.window) {
            return Some(window);
        }
        #[cfg(all(target_vendor = "apple", not(target_os = "macos")))]
        if let Some(window) = winit_uikit::windo_window(&*self.window) {
            return Some(window);
        }
        None
    }
}

impl Window for WindowAdapter {
    fn show_keyboard(&self) {
        self.pending().keyboard = Some(true);
        if let Some(native) = self.native() {
            native.show_keyboard();
        }
    }

    fn hide_keyboard(&self) {
        self.pending().keyboard = Some(false);
        if let Some(native) = self.native() {
            native.hide_keyboard();
        }
    }

    fn send_ime_update(&self, update: TextInputUpdate) {
        if let Some(native) = self.native() {
            native.send_ime_update(update.clone());
        }
        self.pending().updates.push(update);
    }
}

impl WinitWindow for WindowAdapter {
    fn window_type(&self) -> WindowType {
        self.window.window_type()
    }

    fn positioner(&self) -> WindowPositioner {
        self.window.positioner()
    }

    fn set_positioner(&self, positioner: WindowPositioner) {
        self.window.set_positioner(positioner)
    }

    fn id(&self) -> WindowId {
        self.window.id()
    }

    fn scale_factor(&self) -> f64 {
        self.window.scale_factor()
    }

    fn request_redraw(&self) {
        self.window.request_redraw()
    }

    fn pre_present_notify(&self) {
        self.window.pre_present_notify()
    }

    fn reset_dead_keys(&self) {
        self.window.reset_dead_keys()
    }

    fn surface_position(&self) -> PhysicalPosition<i32> {
        self.window.surface_position()
    }

    fn outer_position(&self) -> Result<PhysicalPosition<i32>, RequestError> {
        self.window.outer_position()
    }

    fn set_outer_position(&self, position: Position) {
        self.window.set_outer_position(position)
    }

    fn surface_size(&self) -> PhysicalSize<u32> {
        self.window.surface_size()
    }

    fn request_surface_size(&self, size: Size) -> Option<PhysicalSize<u32>> {
        self.window.request_surface_size(size)
    }

    fn outer_size(&self) -> PhysicalSize<u32> {
        self.window.outer_size()
    }

    fn safe_area(&self) -> PhysicalInsets<u32> {
        self.window.safe_area()
    }

    fn set_min_surface_size(&self, min_size: Option<Size>) {
        self.window.set_min_surface_size(min_size)
    }

    fn set_max_surface_size(&self, max_size: Option<Size>) {
        self.window.set_max_surface_size(max_size)
    }

    fn surface_resize_increments(&self) -> Option<PhysicalSize<u32>> {
        self.window.surface_resize_increments()
    }

    fn set_surface_resize_increments(&self, increments: Option<Size>) {
        self.window.set_surface_resize_increments(increments)
    }

    fn set_title(&self, title: &str) {
        self.window.set_title(title)
    }

    fn set_transparent(&self, transparent: bool) {
        self.window.set_transparent(transparent)
    }

    fn set_blur(&self, blur: bool) {
        self.window.set_blur(blur)
    }

    fn set_visible(&self, visible: bool) {
        self.window.set_visible(visible)
    }

    fn is_visible(&self) -> Option<bool> {
        self.window.is_visible()
    }

    fn set_resizable(&self, resizable: bool) {
        self.window.set_resizable(resizable)
    }

    fn is_resizable(&self) -> bool {
        self.window.is_resizable()
    }

    fn set_enabled_buttons(&self, buttons: WindowButtons) {
        self.window.set_enabled_buttons(buttons)
    }

    fn enabled_buttons(&self) -> WindowButtons {
        self.window.enabled_buttons()
    }

    fn set_minimized(&self, minimized: bool) {
        self.window.set_minimized(minimized)
    }

    fn is_minimized(&self) -> Option<bool> {
        self.window.is_minimized()
    }

    fn set_maximized(&self, maximized: bool) {
        self.window.set_maximized(maximized)
    }

    fn is_maximized(&self) -> bool {
        self.window.is_maximized()
    }

    fn set_fullscreen(&self, fullscreen: Option<Fullscreen>) {
        self.window.set_fullscreen(fullscreen)
    }

    fn fullscreen(&self) -> Option<Fullscreen> {
        self.window.fullscreen()
    }

    fn set_decorations(&self, decorations: bool) {
        self.window.set_decorations(decorations)
    }

    fn is_decorated(&self) -> bool {
        self.window.is_decorated()
    }

    fn set_window_level(&self, level: WindowLevel) {
        self.window.set_window_level(level)
    }

    fn set_window_icon(&self, window_icon: Option<Icon>) {
        self.window.set_window_icon(window_icon)
    }

    fn request_ime_update(&self, request: ImeRequest) -> Result<(), ImeRequestError> {
        if self.pending().driven {
            return Ok(());
        }
        self.window.request_ime_update(request)
    }

    fn ime_capabilities(&self) -> Option<ImeCapabilities> {
        self.window.ime_capabilities()
    }

    fn focus_window(&self) {
        self.window.focus_window()
    }

    fn has_focus(&self) -> bool {
        self.window.has_focus()
    }

    fn request_user_attention(&self, request_type: Option<UserAttentionType>) {
        self.window.request_user_attention(request_type)
    }

    fn set_theme(&self, theme: Option<Theme>) {
        self.window.set_theme(theme)
    }

    fn theme(&self) -> Option<Theme> {
        self.window.theme()
    }

    fn set_content_protected(&self, protected: bool) {
        self.window.set_content_protected(protected)
    }

    fn title(&self) -> String {
        self.window.title()
    }

    fn set_cursor(&self, cursor: Cursor) {
        self.window.set_cursor(cursor)
    }

    fn set_cursor_position(&self, position: Position) -> Result<(), RequestError> {
        self.window.set_cursor_position(position)
    }

    fn set_cursor_grab(&self, mode: CursorGrabMode) -> Result<(), RequestError> {
        self.window.set_cursor_grab(mode)
    }

    fn set_cursor_visible(&self, visible: bool) {
        self.window.set_cursor_visible(visible)
    }

    fn drag_window(&self) -> Result<(), RequestError> {
        self.window.drag_window()
    }

    fn drag_resize_window(&self, direction: ResizeDirection) -> Result<(), RequestError> {
        self.window.drag_resize_window(direction)
    }

    fn show_window_menu(&self, position: Position) {
        self.window.show_window_menu(position)
    }

    fn set_cursor_hittest(&self, hittest: bool) -> Result<(), RequestError> {
        self.window.set_cursor_hittest(hittest)
    }

    fn current_monitor(&self) -> Option<MonitorHandle> {
        self.window.current_monitor()
    }

    fn available_monitors(&self) -> Box<dyn Iterator<Item = MonitorHandle>> {
        self.window.available_monitors()
    }

    fn primary_monitor(&self) -> Option<MonitorHandle> {
        self.window.primary_monitor()
    }

    fn rwh_06_display_handle(&self) -> &dyn rwh_06::HasDisplayHandle {
        self.window.rwh_06_display_handle()
    }

    fn rwh_06_window_handle(&self) -> &dyn rwh_06::HasWindowHandle {
        self.window.rwh_06_window_handle()
    }
}
