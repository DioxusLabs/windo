use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use android_view::jni::Env;
use android_view::jni::sys::{jint, jlong};
use android_view::ndk::event::{Axis, KeyAction, Keycode, MotionAction, ToolType};
use android_view::{
    CallbackCtx, Configuration, Context, EditorInfo, InputConnection, InsetsType, KeyCharacterMap,
    KeyEvent, MotionEvent, Rect, RustView, SurfaceHolder, View, ViewPeer, register_view_peer,
};
use dpi::{PhysicalPosition, PhysicalSize};
use windo_core::application::ApplicationHandler;
use windo_core::cursor::{CustomCursor, CustomCursorSource};
use windo_core::error::{CreateWindowError, CustomCursorError, EventLoopError};
use windo_core::event::{self, DeviceId, FingerId, Force, StartCause, SurfaceSizeWriter};
use windo_core::event_loop::never_return::EventLoopExtNeverReturn;
use windo_core::event_loop::register::EventLoopExtRegister;
use windo_core::event_loop::{
    ActiveEventLoop as CoreActiveEventLoop, ControlFlow, DeviceEvents, EventLoopProvider,
    EventLoopProxy as CoreEventLoopProxy, EventLoopProxyProvider,
    OwnedDisplayHandle as CoreOwnedDisplayHandle,
};
use windo_core::monitor::MonitorHandle as CoreMonitorHandle;
use windo_core::text_input::text_input_client::Edit;
use windo_core::window::{self, KeyboardState, Theme, Window as CoreWindow, WindowAttributes};

use crate::keycodes::{self, KeyMapChar};
use crate::text_input::{self, Change, Connection, TextInput};
use crate::window::{Shared, Window};

/// `View.VISIBLE`
const VISIBLE: jint = 0;

/// `KeyCharacterMap.COMBINING_ACCENT`
const COMBINING_ACCENT: u32 = 0x8000_0000;
/// `KeyCharacterMap.COMBINING_ACCENT_MASK`
const COMBINING_ACCENT_MASK: u32 = 0x7fff_ffff;

// `android.content.res.Configuration` constants.
const UI_MODE_NIGHT_MASK: jint = 0x30;
const UI_MODE_NIGHT_NO: jint = 0x10;
const UI_MODE_NIGHT_YES: jint = 0x20;

type AppSlot = Rc<RefCell<Option<Box<dyn ApplicationHandler>>>>;

/// The on-screen keyboard and the part of the view that it covers. The view's surface has the
/// bounds of the view, so this is in surface coordinates.
fn keyboard_state<'local>(
    env: &mut Env<'local>,
    view: &View<'local>,
    size: PhysicalSize<u32>,
) -> Option<KeyboardState> {
    // `None` while the view is detached.
    let ime = view.window_insets(env, InsetsType::IME)?;
    let visible = view.window_insets_visible(env, InsetsType::IME);
    let (x, y) = view.location_in_window(env);
    let (root_width, root_height) = view.root_view_size(env);
    let (width, height) = (size.width as jint, size.height as jint);
    // The input method's window is docked to the bottom of the window.
    let x0 = (ime.left - x).max(0);
    let x1 = (root_width - ime.right - x).min(width);
    let y0 = (root_height - ime.bottom - y).max(0);
    let y1 = (root_height - y).min(height);
    let occluded = (ime.bottom > 0 && x0 < x1 && y0 < y1).then(|| {
        (PhysicalPosition::new(x0, y0).cast(), PhysicalSize::new(x1 - x0, y1 - y0).cast())
    });
    Some(KeyboardState::new(visible, occluded))
}

fn scale_factor<'local>(env: &mut Env<'local>, context: &Context<'local>) -> f64 {
    let resources = context.get_resources(env).unwrap();
    let metrics = resources.get_display_metrics(env).unwrap();
    metrics.density(env).unwrap() as f64
}

/// The theme in a `Configuration`'s `uiMode`, or `None` if it does not specify one.
fn theme<'local>(env: &mut Env<'local>, config: &Configuration<'local>) -> Option<Theme> {
    match config.ui_mode(env).unwrap() & UI_MODE_NIGHT_MASK {
        UI_MODE_NIGHT_NO => Some(Theme::Light),
        UI_MODE_NIGHT_YES => Some(Theme::Dark),
        _ => None,
    }
}

fn initial_theme<'local>(env: &mut Env<'local>, context: &Context<'local>) -> Option<Theme> {
    let resources = context.get_resources(env).unwrap();
    let config = resources.get_configuration(env).unwrap();
    theme(env, &config)
}

fn is_modifier(keycode: Keycode) -> bool {
    matches!(
        keycode,
        Keycode::ShiftLeft
            | Keycode::ShiftRight
            | Keycode::CtrlLeft
            | Keycode::CtrlRight
            | Keycode::AltLeft
            | Keycode::AltRight
            | Keycode::MetaLeft
            | Keycode::MetaRight
            | Keycode::CapsLock
            | Keycode::NumLock
            | Keycode::ScrollLock
            | Keycode::Function
            | Keycode::Sym
    )
}

fn show_soft_input<'local>(env: &mut Env<'local>, view: &RustView<'local>) {
    let imm = view.input_method_manager(env).unwrap();
    imm.show_soft_input(env, view, 0).unwrap();
}

fn hide_soft_input<'local>(env: &mut Env<'local>, view: &RustView<'local>) {
    let imm = view.input_method_manager(env).unwrap();
    let window_token = view.as_view().get_window_token(env).unwrap();
    imm.hide_soft_input_from_window(env, &window_token, 0).unwrap();
}

/// The not-yet-running event loop for one `RustView`.
///
/// Create it in the view's native `newViewPeer` method, register the application with
/// [`EventLoop::register_app`], and return the resulting peer ID to Java. Nothing blocks: the
/// application is driven from the view's callbacks on the UI thread.
///
/// This also implements `windo-core`'s [`EventLoopProvider`] and [`EventLoopExtRegister`], so
/// that it can be plugged into `windo::event_loop::EventLoop::from_backend` once a windo release
/// has it.
pub struct EventLoop {
    peer: jlong,
    app: AppSlot,
    active: ActiveEventLoop,
}

impl fmt::Debug for EventLoop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventLoop").field("peer", &self.peer).finish_non_exhaustive()
    }
}

impl EventLoop {
    /// Creates the event loop for `view`, and registers a view peer for it.
    ///
    /// With the `ndk-context` feature (on by default), the first call in the process also
    /// initializes the `ndk-context` crate's Android context, as `android-activity` does.
    pub fn new<'local>(
        env: &mut Env<'local>,
        view: &RustView<'local>,
        context: &Context<'local>,
    ) -> Self {
        #[cfg(feature = "ndk-context")]
        context.init_ndk_context(env);

        let shared = Arc::new(Shared::new(
            view.handle(env),
            scale_factor(env, context),
            initial_theme(env, context),
        ));
        let active = ActiveEventLoop {
            shared,
            control_flow: Rc::new(Cell::new(ControlFlow::default())),
            exit: Rc::new(Cell::new(false)),
        };
        let app: AppSlot = Rc::new(RefCell::new(None));
        let peer = register_view_peer(Peer::new(active.clone(), app.clone()));
        Self { peer, app, active }
    }

    /// The ID of the view peer, to be returned from `newViewPeer`.
    pub fn peer(&self) -> jlong {
        self.peer
    }

    /// Registers the application and returns the ID of the view peer, to be returned from
    /// `newViewPeer`.
    pub fn register_app(self, app: impl ApplicationHandler + 'static) -> jlong {
        *self.app.borrow_mut() = Some(Box::new(app));
        self.peer
    }

    /// Runs `main` with an event loop for `view` installed as the thread's current event loop,
    /// and returns the ID of the view peer, to be returned from `newViewPeer`.
    ///
    /// This is for applications whose entry point builds its own event loop and "runs" it:
    /// `main` is expected to take the event loop with [`EventLoop::current`] and to hand its
    /// application to [`EventLoop::run_app`], which returns immediately.
    pub fn with_current<'local>(
        env: &mut Env<'local>,
        view: &RustView<'local>,
        context: &Context<'local>,
        main: impl FnOnce(),
    ) -> jlong {
        let event_loop = Self::new(env, view, context);
        let peer = event_loop.peer;
        CURRENT.with(|current| *current.borrow_mut() = Some(event_loop));
        main();
        if CURRENT.with(|current| current.borrow_mut().take()).is_some() {
            tracing::warn!("no application was registered with the view's event loop");
        }
        peer
    }

    /// Takes the event loop installed by [`EventLoop::with_current`].
    pub fn current() -> Option<Self> {
        CURRENT.with(|current| current.borrow_mut().take())
    }

    /// Registers the application and returns immediately, for code written against
    /// `windo::event_loop::EventLoop::run_app`.
    pub fn run_app(self, app: Box<dyn ApplicationHandler>) -> Result<(), EventLoopError> {
        self.register_app(app);
        Ok(())
    }

    pub fn create_proxy(&self) -> CoreEventLoopProxy {
        self.active.create_proxy()
    }

    pub fn set_control_flow(&self, control_flow: ControlFlow) {
        self.active.set_control_flow(control_flow);
    }
}

thread_local! {
    static CURRENT: RefCell<Option<EventLoop>> = const { RefCell::new(None) };
}

/// Shorthand for `EventLoop::new(..).register_app(app)`.
pub fn register_app<'local>(
    env: &mut Env<'local>,
    view: &RustView<'local>,
    context: &Context<'local>,
    app: impl ApplicationHandler + 'static,
) -> jlong {
    EventLoop::new(env, view, context).register_app(app)
}

impl EventLoopProvider for EventLoop {
    /// Registers the application and returns immediately.
    fn run_app(self: Box<Self>, app: Box<dyn ApplicationHandler>) -> Result<(), EventLoopError> {
        EventLoop::run_app(*self, app)
    }

    fn into_register(
        self: Box<Self>,
    ) -> Result<Box<dyn EventLoopExtRegister>, Box<dyn EventLoopProvider>> {
        Ok(self)
    }

    fn into_never_return(
        self: Box<Self>,
    ) -> Result<Box<dyn EventLoopExtNeverReturn>, Box<dyn EventLoopProvider>> {
        Err(self)
    }

    fn create_proxy(&self) -> CoreEventLoopProxy {
        self.active.create_proxy()
    }

    fn owned_display_handle(&self) -> CoreOwnedDisplayHandle {
        self.active.owned_display_handle()
    }

    fn rwh_06_handle(&self) -> &dyn rwh_06::HasDisplayHandle {
        &self.active
    }

    fn listen_device_events(&self, _allowed: DeviceEvents) {}

    fn set_control_flow(&self, control_flow: ControlFlow) {
        self.active.set_control_flow(control_flow);
    }

    fn create_custom_cursor(
        &self,
        _custom_cursor: CustomCursorSource,
    ) -> Result<CustomCursor, CustomCursorError> {
        Err(CustomCursorError::NotSupported)
    }
}

impl EventLoopExtRegister for EventLoop {
    fn register_app(self: Box<Self>, app: Box<dyn ApplicationHandler>) {
        EventLoop::register_app(*self, app);
    }
}

#[derive(Debug)]
pub struct EventLoopProxy {
    shared: Arc<Shared>,
}

impl EventLoopProxyProvider for EventLoopProxy {
    fn wake_up(&self) {
        self.shared.wake_up_proxy();
    }
}

#[derive(Debug, Clone)]
pub struct ActiveEventLoop {
    pub(crate) shared: Arc<Shared>,
    control_flow: Rc<Cell<ControlFlow>>,
    exit: Rc<Cell<bool>>,
}

impl CoreActiveEventLoop for ActiveEventLoop {
    fn create_proxy(&self) -> CoreEventLoopProxy {
        CoreEventLoopProxy::new(Arc::new(EventLoopProxy { shared: self.shared.clone() }))
    }

    fn create_window(
        &self,
        window_attributes: WindowAttributes,
    ) -> Result<Box<dyn CoreWindow>, CreateWindowError> {
        match window_attributes.window_type() {
            window::WindowType::Window => (),
            window::WindowType::Popup => return Err(CreateWindowError::PopupNotSupported),
            window::WindowType::Dialog => return Err(CreateWindowError::DialogNotSupported),
            _ => panic!("Unknown WindowType"),
        }

        // The window *is* the view, which already exists, so the attributes are ignored.
        Ok(Box::new(Window { shared: self.shared.clone() }))
    }

    fn create_custom_cursor(
        &self,
        _source: CustomCursorSource,
    ) -> Result<CustomCursor, CustomCursorError> {
        Err(CustomCursorError::NotSupported)
    }

    fn available_monitors(&self) -> Box<dyn Iterator<Item = CoreMonitorHandle>> {
        Box::new(std::iter::empty())
    }

    fn primary_monitor(&self) -> Option<CoreMonitorHandle> {
        None
    }

    fn system_theme(&self) -> Option<Theme> {
        self.shared.state.lock().unwrap().theme
    }

    fn listen_device_events(&self, _allowed: DeviceEvents) {}

    fn set_control_flow(&self, control_flow: ControlFlow) {
        self.control_flow.set(control_flow)
    }

    fn control_flow(&self) -> ControlFlow {
        self.control_flow.get()
    }

    /// Drops the application handler. The view (and its activity) stay alive; it is up to the
    /// embedder to remove the view or finish the activity.
    fn exit(&self) {
        self.exit.set(true)
    }

    fn exiting(&self) -> bool {
        self.exit.get()
    }

    fn owned_display_handle(&self) -> CoreOwnedDisplayHandle {
        CoreOwnedDisplayHandle::new(Arc::new(OwnedDisplayHandle))
    }

    fn rwh_06_handle(&self) -> &dyn rwh_06::HasDisplayHandle {
        self
    }
}

impl rwh_06::HasDisplayHandle for ActiveEventLoop {
    fn display_handle(&self) -> Result<rwh_06::DisplayHandle<'_>, rwh_06::HandleError> {
        Ok(rwh_06::DisplayHandle::android())
    }
}

struct OwnedDisplayHandle;

impl rwh_06::HasDisplayHandle for OwnedDisplayHandle {
    fn display_handle(&self) -> Result<rwh_06::DisplayHandle<'_>, rwh_06::HandleError> {
        Ok(rwh_06::DisplayHandle::android())
    }
}

/// Stands in for the application while none is registered, so that the peer's bookkeeping runs
/// through the same code either way.
struct Unregistered;

impl ApplicationHandler for Unregistered {
    fn can_create_surfaces(&mut self, _: &dyn CoreActiveEventLoop) {}

    fn window_event(
        &mut self,
        _: &dyn CoreActiveEventLoop,
        _: window::WindowId,
        _: event::WindowEvent,
    ) {
    }
}

/// The `ViewPeer` that drives the application.
struct Peer {
    active: ActiveEventLoop,
    app: AppSlot,
    /// Whether `new_events(StartCause::Init)` has been delivered.
    started: bool,
    /// Whether the handler has been dropped because of `ActiveEventLoop::exit`.
    exited: bool,
    /// Whether the view's window is visible; `resumed` has been delivered.
    resumed: bool,
    /// Whether the view has a surface; `can_create_surfaces` has been delivered.
    has_surface: bool,
    view_focused: bool,
    window_focused: bool,
    /// A `RedrawRequested` event is due at the next frame.
    pending_redraw: bool,
    frame_callback_posted: bool,
    /// The deadline the delayed callback is currently armed for.
    delayed_callback_deadline: Option<Instant>,
    /// When the previous iteration finished, for `StartCause`.
    wait_start: Instant,
    primary_pointer: Option<FingerId>,
    combining_accent: Option<char>,
    ignore_volume_keys: bool,
    text_input: TextInput,
    /// Show the soft keyboard again on the next wake-up, if the document that has focus is still
    /// that of this generation.
    show_soft_input_on_wake_up: Option<u64>,
    /// The on-screen keyboard, as Android last described it.
    keyboard: KeyboardState,
    /// What the application was last told with `WindowEvent::KeyboardVisibilityChanged`.
    keyboard_reported: KeyboardState,
}

impl Peer {
    fn new(active: ActiveEventLoop, app: AppSlot) -> Self {
        let text_input_shared = active.shared.clone();
        Self {
            active,
            app,
            started: false,
            exited: false,
            resumed: false,
            has_surface: false,
            view_focused: false,
            window_focused: false,
            pending_redraw: false,
            frame_callback_posted: false,
            delayed_callback_deadline: None,
            wait_start: Instant::now(),
            primary_pointer: None,
            combining_accent: None,
            ignore_volume_keys: true,
            text_input: TextInput::new(text_input_shared),
            show_soft_input_on_wake_up: None,
            keyboard: KeyboardState::default(),
            keyboard_reported: KeyboardState::default(),
        }
    }

    fn start_cause(&self) -> StartCause {
        let start = self.wait_start;
        match self.active.control_flow() {
            ControlFlow::Poll => StartCause::Poll,
            ControlFlow::Wait => StartCause::WaitCancelled { start, requested_resume: None },
            ControlFlow::WaitUntil(deadline) => {
                if Instant::now() < deadline {
                    StartCause::WaitCancelled { start, requested_resume: Some(deadline) }
                } else {
                    StartCause::ResumeTimeReached { start, requested_resume: deadline }
                }
            },
        }
    }

    /// Runs one event loop iteration, with `f` delivering the events that caused it.
    fn iteration<'local>(
        &mut self,
        ctx: &mut CallbackCtx<'_, 'local>,
        f: impl FnOnce(&mut Self, &mut CallbackCtx<'_, 'local>, &mut dyn ApplicationHandler),
    ) {
        let app = if self.exited { None } else { self.app.borrow_mut().take() };
        let Some(mut app) = app else {
            // Keep track of the view's state, so that an application registered later can be
            // brought up to date.
            f(self, ctx, &mut Unregistered);
            return;
        };

        self.active.shared.state.lock().unwrap().dispatching = true;

        if self.started {
            app.new_events(&self.active, self.start_cause());
        } else {
            self.started = true;
            app.new_events(&self.active, StartCause::Init);
            if self.resumed {
                app.resumed(&self.active);
            }
            if self.has_surface {
                app.can_create_surfaces(&self.active);
            }
        }

        f(self, ctx, &mut *app);

        if self.keyboard != self.keyboard_reported {
            self.keyboard_reported = self.keyboard;
            app.window_event(
                &self.active,
                self.active.shared.id,
                event::WindowEvent::KeyboardVisibilityChanged(self.keyboard),
            );
        }

        if self.active.shared.proxy_wake_up.swap(false, Ordering::AcqRel) {
            app.proxy_wake_up(&self.active);
        }

        app.about_to_wait(&self.active);

        if self.active.exiting() {
            self.text_input.stop().apply(ctx);
            self.active.shared.state.lock().unwrap().requests.keyboard = None;
            if self.has_surface {
                app.destroy_surfaces(&self.active);
            }
            drop(app);
            self.exited = true;
        } else {
            let focused = self.view_focused && self.window_focused;
            let mut change = self.text_input.poll(&mut *app, focused);
            self.keyboard_requests(&mut change);
            if change.shows() {
                // The request is ignored if the window is only just being focused, before the
                // input method is serving the view, so it is repeated after this callback.
                self.show_soft_input_on_wake_up = Some(self.text_input.generation());
                self.active.shared.view.wake_up();
            }
            change.apply(ctx);
            *self.app.borrow_mut() = Some(app);
        }

        self.finish_iteration(ctx);
    }

    /// Takes what the application asked of the on-screen keyboard through
    /// `Window::show_keyboard` and `hide_keyboard`.
    ///
    /// The `InputMethodManager` calls are made once the peer has been released, so the input
    /// method is free to call back into the view and the application.
    fn keyboard_requests(&mut self, change: &mut Change) {
        let request = self.active.shared.state.lock().unwrap().requests.keyboard.take();
        match request {
            Some(true) if self.text_input.is_active() => change.show(),
            // The document stays, and with it the input connection.
            Some(false) => {
                self.show_soft_input_on_wake_up = None;
                change.hide();
            },
            _ => {},
        }
    }

    /// Executes the requests made through `Window` and arms the callbacks that will start the
    /// next iteration.
    fn finish_iteration(&mut self, ctx: &mut CallbackCtx) {
        let requests = {
            let mut state = self.active.shared.state.lock().unwrap();
            state.dispatching = false;
            // What `Window` was asked since this iteration looked is left for the next one.
            if state.requests.keyboard.is_some() || !state.text_input.pending.is_empty() {
                self.active.shared.view.wake_up();
            }
            let requests = &mut state.requests;
            (std::mem::take(&mut requests.redraw), requests.soft_input.take())
        };
        let (redraw, soft_input) = requests;
        self.pending_redraw |= redraw;
        match soft_input {
            // These call back into the view synchronously (`onCreateInputConnection`), so they
            // must run after the peer has been released.
            Some(true) => ctx.push_static_deferred_callback(show_soft_input),
            Some(false) => ctx.push_static_deferred_callback(hide_soft_input),
            None => {},
        }

        if self.exited {
            self.cancel_callbacks(ctx);
            return;
        }

        let control_flow = self.active.control_flow();

        let needs_frame =
            (self.pending_redraw && self.has_surface) || control_flow == ControlFlow::Poll;
        if needs_frame && !self.frame_callback_posted {
            ctx.view.post_frame_callback(ctx.env).unwrap();
            self.frame_callback_posted = true;
        }

        let deadline = match control_flow {
            ControlFlow::WaitUntil(deadline) => Some(deadline),
            _ => None,
        };
        if deadline != self.delayed_callback_deadline {
            if self.delayed_callback_deadline.is_some() {
                ctx.view.remove_delayed_callbacks(ctx.env).unwrap();
            }
            if let Some(deadline) = deadline {
                let delay = deadline.saturating_duration_since(Instant::now());
                // Round up, so that we don't wake up just before the deadline.
                let millis = delay.as_nanos().div_ceil(1_000_000).min(i64::MAX as u128) as i64;
                ctx.view.post_delayed(ctx.env, millis).unwrap();
            }
            self.delayed_callback_deadline = deadline;
        }

        self.wait_start = Instant::now();
    }

    fn cancel_callbacks(&mut self, ctx: &mut CallbackCtx) {
        if self.frame_callback_posted {
            ctx.view.remove_frame_callback(ctx.env).unwrap();
            self.frame_callback_posted = false;
        }
        if self.delayed_callback_deadline.take().is_some() {
            ctx.view.remove_delayed_callbacks(ctx.env).unwrap();
        }
    }

    fn update_focus(&mut self, ctx: &mut CallbackCtx) {
        let has_focus = self.view_focused && self.window_focused;
        self.iteration(ctx, |this, _ctx, app| {
            let mut state = this.active.shared.state.lock().unwrap();
            let changed = state.has_focus != has_focus;
            state.has_focus = has_focus;
            drop(state);
            if changed {
                this.text_input.focus_changed(app);
                app.window_event(
                    &this.active,
                    this.active.shared.id,
                    event::WindowEvent::Focused(has_focus),
                );
            }
        });
    }

    fn update_scale_factor(
        &mut self,
        ctx: &mut CallbackCtx,
        app: &mut dyn ApplicationHandler,
        scale_factor: f64,
    ) {
        let mut state = self.active.shared.state.lock().unwrap();
        if (state.scale_factor - scale_factor).abs() < f64::EPSILON {
            return;
        }
        state.scale_factor = scale_factor;
        let surface_size = state.surface_size;
        drop(state);
        let _ = ctx;
        // The size of the view is determined by its parent, so the writer is not honoured.
        let new_surface_size = Arc::new(Mutex::new(surface_size));
        let event = event::WindowEvent::ScaleFactorChanged {
            scale_factor,
            surface_size_writer: SurfaceSizeWriter::new(Arc::downgrade(&new_surface_size)),
        };
        app.window_event(&self.active, self.active.shared.id, event);
    }

    fn update_theme(&mut self, app: &mut dyn ApplicationHandler, theme: Option<Theme>) {
        let previous =
            std::mem::replace(&mut self.active.shared.state.lock().unwrap().theme, theme);
        if let Some(theme) = theme.filter(|_| theme != previous) {
            app.window_event(
                &self.active,
                self.active.shared.id,
                event::WindowEvent::ThemeChanged(theme),
            );
        }
    }

    fn on_key_event<'local>(
        &mut self,
        ctx: &mut CallbackCtx<'_, 'local>,
        keycode: Keycode,
        key: &KeyEvent<'local>,
        from_input_connection: bool,
    ) -> bool {
        // Leave the volume keys to the system, as `windo-android` does by default.
        if self.ignore_volume_keys
            && matches!(keycode, Keycode::VolumeUp | Keycode::VolumeDown | Keycode::VolumeMute)
        {
            return false;
        }

        let action = key.action(ctx.env);
        let state = match action {
            KeyAction::Down => event::ElementState::Pressed,
            _ => event::ElementState::Released,
        };
        let key_char = self.character_map_and_combine_key(ctx.env, key, action);
        let logical_key = keycodes::to_logical(key_char, keycode);
        let text = if state == event::ElementState::Pressed {
            logical_key.to_text().map(smol_str::SmolStr::new)
        } else {
            None
        };
        let event = event::WindowEvent::KeyboardInput {
            device_id: Some(DeviceId::from_raw(key.get_device_id(ctx.env).unwrap() as i64)),
            event_time: None,
            event: event::KeyEvent {
                state,
                physical_key: keycodes::to_physical_key(keycode),
                logical_key: logical_key.clone(),
                location: keycodes::to_location(keycode),
                repeat: key.get_repeat_count(ctx.env).unwrap() > 0,
                text: text.clone(),
                text_with_all_modifiers: text,
                key_without_modifiers: logical_key,
            },
            is_synthetic: false,
        };

        let ends_composition = state == event::ElementState::Pressed && !is_modifier(keycode);
        self.iteration(ctx, |this, _ctx, app| {
            if from_input_connection && !this.text_input.is_connected() {
                tracing::debug!("dropping a key for a document that lost focus");
                return;
            }
            // The input method saw the key first and left it to the application, which would
            // otherwise take it for one that belongs to the composition.
            if ends_composition {
                this.text_input.edit(app, |c| c.finish_composing_text());
            }
            app.window_event(&this.active, this.active.shared.id, event);
        });
        true
    }

    /// Maps the key event to a unicode character or dead key accent using the device's
    /// `KeyCharacterMap`, combining it with a preceding dead key if there is one.
    fn character_map_and_combine_key<'local>(
        &mut self,
        env: &mut Env<'local>,
        key: &KeyEvent<'local>,
        action: KeyAction,
    ) -> Option<KeyMapChar> {
        let unicode = key.get_unicode_char(env).unwrap() as u32;
        if unicode == 0 {
            // Leave any combining accent in tact (this matches how other Android apps work).
            return None;
        }
        if unicode & COMBINING_ACCENT != 0 {
            let accent = char::from_u32(unicode & COMBINING_ACCENT_MASK)?;
            if action == KeyAction::Down {
                self.combining_accent = Some(accent);
            }
            return Some(KeyMapChar::CombiningAccent(accent));
        }
        let unicode = char::from_u32(unicode)?;
        if unicode.is_control() {
            // Enter, Tab, etc. are reported as named keys instead.
            return None;
        }
        if action != KeyAction::Down {
            return Some(KeyMapChar::Unicode(unicode));
        }
        // Dead keys are only combined on key down.
        let combined = match self.combining_accent.take() {
            Some(accent) => {
                let combined =
                    KeyCharacterMap::get_dead_char(env, accent as jint, unicode as jint).unwrap();
                if combined == 0 { None } else { char::from_u32(combined as u32) }
            },
            None => Some(unicode),
        };
        combined.map(KeyMapChar::Unicode)
    }
}

impl ViewPeer for Peer {
    fn on_key_down<'local>(
        &mut self,
        ctx: &mut CallbackCtx<'_, 'local>,
        key_code: Keycode,
        event: &KeyEvent<'local>,
    ) -> bool {
        self.on_key_event(ctx, key_code, event, false)
    }

    fn on_key_up<'local>(
        &mut self,
        ctx: &mut CallbackCtx<'_, 'local>,
        key_code: Keycode,
        event: &KeyEvent<'local>,
    ) -> bool {
        self.on_key_event(ctx, key_code, event, false)
    }

    fn on_touch_event<'local>(
        &mut self,
        ctx: &mut CallbackCtx<'_, 'local>,
        motion_event: &MotionEvent<'local>,
    ) -> bool {
        let env = &mut *ctx.env;
        let device_id = Some(DeviceId::from_raw(motion_event.get_device_id(env).unwrap() as i64));
        let action = motion_event.action_masked(env);

        let pointer_indices = match action {
            MotionAction::Down
            | MotionAction::PointerDown
            | MotionAction::Up
            | MotionAction::PointerUp => {
                let index = motion_event.get_action_index(env).unwrap();
                index..index + 1
            },
            MotionAction::Move | MotionAction::Cancel => {
                0..motion_event.get_pointer_count(env).unwrap()
            },
            // TODO: mouse and stylus events
            _ => return false,
        };

        let mut events = Vec::new();
        for index in pointer_indices {
            // TODO: mouse and stylus events
            if motion_event.tool_type(env, index) != ToolType::Finger {
                continue;
            }
            let position = PhysicalPosition {
                x: motion_event.get_x_int(env, index).unwrap() as f64,
                y: motion_event.get_y_int(env, index).unwrap() as f64,
            };
            let finger_id =
                FingerId::from_raw(motion_event.get_pointer_id(env, index).unwrap() as usize);
            let force =
                Some(Force::Normalized(motion_event.axis(env, Axis::Pressure, index) as f64));

            match action {
                MotionAction::Down | MotionAction::PointerDown => {
                    let primary = action == MotionAction::Down;
                    if primary {
                        self.primary_pointer = Some(finger_id);
                    }
                    events.push(event::WindowEvent::PointerEntered {
                        device_id,
                        event_time: None,
                        primary,
                        position,
                        kind: event::PointerKind::Touch(finger_id),
                    });
                    events.push(event::WindowEvent::PointerButton {
                        device_id,
                        event_time: None,
                        primary,
                        state: event::ElementState::Pressed,
                        position,
                        button: event::ButtonSource::Touch { finger_id, force },
                        is_macos_activation_click: false,
                    });
                },
                MotionAction::Move => {
                    events.push(event::WindowEvent::PointerMoved {
                        device_id,
                        event_time: None,
                        history: Vec::new(),
                        primary: self.primary_pointer == Some(finger_id),
                        position,
                        source: event::PointerSource::Touch { finger_id, force },
                    });
                },
                MotionAction::Up | MotionAction::PointerUp | MotionAction::Cancel => {
                    let primary = action == MotionAction::Up
                        || (action == MotionAction::Cancel
                            && self.primary_pointer == Some(finger_id));
                    if primary {
                        self.primary_pointer = None;
                    }
                    if action != MotionAction::Cancel {
                        events.push(event::WindowEvent::PointerButton {
                            device_id,
                            event_time: None,
                            primary,
                            state: event::ElementState::Released,
                            position,
                            button: event::ButtonSource::Touch { finger_id, force },
                            is_macos_activation_click: false,
                        });
                    }
                    events.push(event::WindowEvent::PointerLeft {
                        device_id,
                        event_time: None,
                        primary,
                        position: Some(position),
                        kind: event::PointerKind::Touch(finger_id),
                    });
                },
                _ => unreachable!(),
            }
        }

        if events.is_empty() {
            return false;
        }
        self.iteration(ctx, |this, _ctx, app| {
            for event in events {
                app.window_event(&this.active, this.active.shared.id, event);
            }
        });
        true
    }

    fn on_focus_changed<'local>(
        &mut self,
        ctx: &mut CallbackCtx<'_, 'local>,
        gain_focus: bool,
        _direction: jint,
        _previously_focused_rect: Option<&Rect<'local>>,
    ) {
        self.view_focused = gain_focus;
        self.update_focus(ctx);
    }

    fn on_window_focus_changed(&mut self, ctx: &mut CallbackCtx, has_window_focus: bool) {
        self.window_focused = has_window_focus;
        // The view may have been focused before the peer could observe it.
        self.view_focused = ctx.view.as_view().is_focused(ctx.env).unwrap();
        self.update_focus(ctx);
    }

    fn on_attached_to_window(&mut self, ctx: &mut CallbackCtx) {
        // `on_window_focus_changed` is not called if the window already has focus.
        let has_window_focus = ctx.view.as_view().has_window_focus(ctx.env).unwrap();
        if has_window_focus {
            self.on_window_focus_changed(ctx, true);
        }
    }

    fn on_detached_from_window(&mut self, ctx: &mut CallbackCtx) {
        // `android-view` drops the peer (and with it the application) after this callback.
        self.iteration(ctx, |this, _ctx, app| {
            if this.resumed {
                this.resumed = false;
                app.suspended(&this.active);
            }
        });
    }

    fn on_window_visibility_changed(&mut self, ctx: &mut CallbackCtx, visibility: jint) {
        let visible = visibility == VISIBLE;
        self.iteration(ctx, |this, _ctx, app| {
            if visible && !this.resumed {
                this.resumed = true;
                app.resumed(&this.active);
            } else if !visible && this.resumed {
                this.resumed = false;
                app.suspended(&this.active);
            }
        });
    }

    fn on_configuration_changed<'local>(
        &mut self,
        ctx: &mut CallbackCtx<'_, 'local>,
        new_config: &Configuration<'local>,
    ) {
        // `DisplayMetrics.DENSITY_DEFAULT` is 160.
        let scale_factor = new_config.density_dpi(ctx.env).unwrap() as f64 / 160.0;
        let theme = theme(ctx.env, new_config);
        self.iteration(ctx, |this, ctx, app| {
            this.update_scale_factor(ctx, app, scale_factor);
            this.update_theme(app, theme);
        });
    }

    fn surface_created<'local>(
        &mut self,
        ctx: &mut CallbackCtx<'_, 'local>,
        holder: &SurfaceHolder<'local>,
    ) {
        let native_window = holder.get_surface(ctx.env).unwrap().to_native_window(ctx.env);
        let surface_size =
            PhysicalSize::new(native_window.width() as u32, native_window.height() as u32);
        self.iteration(ctx, |this, _ctx, app| {
            let mut state = this.active.shared.state.lock().unwrap();
            state.native_window = Some(native_window);
            state.surface_size = surface_size;
            drop(state);
            this.has_surface = true;
            app.can_create_surfaces(&this.active);
        });
    }

    fn surface_changed<'local>(
        &mut self,
        ctx: &mut CallbackCtx<'_, 'local>,
        _holder: &SurfaceHolder<'local>,
        _format: jint,
        width: jint,
        height: jint,
    ) {
        let surface_size = PhysicalSize::new(width as u32, height as u32);
        // The part of the view under the keyboard changes with the view's bounds.
        if let Some(keyboard) = keyboard_state(ctx.env, ctx.view.as_view(), surface_size) {
            self.keyboard = keyboard;
        }
        let context = ctx.view.as_view().get_context(ctx.env).unwrap();
        let scale_factor = scale_factor(ctx.env, &context);
        self.iteration(ctx, |this, ctx, app| {
            this.update_scale_factor(ctx, app, scale_factor);
            this.active.shared.state.lock().unwrap().surface_size = surface_size;
            // `surfaceChanged` is always called at least once after `surfaceCreated`, so the
            // application always gets an initial size and redraw.
            let event = event::WindowEvent::SurfaceResized(surface_size);
            app.window_event(&this.active, this.active.shared.id, event);
            this.pending_redraw = true;
        });
    }

    fn surface_destroyed<'local>(
        &mut self,
        ctx: &mut CallbackCtx<'_, 'local>,
        _holder: &SurfaceHolder<'local>,
    ) {
        self.iteration(ctx, |this, _ctx, app| {
            // The application must drop everything that refers to the native window here.
            if this.has_surface {
                app.destroy_surfaces(&this.active);
            }
            this.has_surface = false;
            this.active.shared.state.lock().unwrap().native_window = None;
        });
    }

    fn do_frame(&mut self, ctx: &mut CallbackCtx, _frame_time_nanos: jlong) {
        self.frame_callback_posted = false;
        self.iteration(ctx, |this, _ctx, app| {
            if this.pending_redraw && this.has_surface {
                this.pending_redraw = false;
                let event = event::WindowEvent::RedrawRequested;
                app.window_event(&this.active, this.active.shared.id, event);
            }
        });
    }

    fn delayed_callback(&mut self, ctx: &mut CallbackCtx) {
        self.delayed_callback_deadline = None;
        self.iteration(ctx, |_, _, _| {});
    }

    /// Runs for `EventLoopProxy::wake_up`, and for `Window` requests made outside of a callback.
    fn wake_up(&mut self, ctx: &mut CallbackCtx) {
        self.iteration(ctx, |_, _, _| {});
        let show = self.show_soft_input_on_wake_up.take();
        if show == Some(self.text_input.generation()) && self.text_input.is_active() {
            let mut change = Change::default();
            change.show();
            change.apply(ctx);
        }
    }

    fn on_apply_window_insets(&mut self, ctx: &mut CallbackCtx<'_, '_>) {
        let size = self.active.shared.state.lock().unwrap().surface_size;
        if let Some(keyboard) = keyboard_state(ctx.env, ctx.view.as_view(), size) {
            self.keyboard = keyboard;
        }
        if self.keyboard != self.keyboard_reported {
            self.iteration(ctx, |_, _, _| {});
        }
    }

    fn as_input_connection(&mut self) -> Option<&mut dyn InputConnection> {
        // Without an input connection the soft keyboard can still be shown, and delivers key
        // events.
        let mut app = self.app.try_borrow_mut().ok()?;
        self.text_input.with_client(&mut **app.as_mut()?, |_| ())?;
        drop(app);
        Some(self)
    }
}

impl Peer {
    /// Reads from the document that the input connection is for, outside of an iteration.
    fn read<R>(&mut self, f: impl FnOnce(&mut Connection<'_>) -> R) -> Option<R> {
        if !self.text_input.is_connected() {
            return None;
        }
        let mut app = self.app.try_borrow_mut().ok()?;
        self.text_input.with_client(&mut **app.as_mut()?, f)
    }

    /// Lets the input method work on the document that the input connection is for. This is an
    /// iteration, so that the application gets to react to it in `about_to_wait`, and the resulting
    /// selection is reported.
    fn with_connected(
        &mut self,
        ctx: &mut CallbackCtx,
        f: impl FnOnce(&mut TextInput, &mut dyn ApplicationHandler) -> bool,
    ) -> bool {
        let mut result = false;
        self.iteration(ctx, |this, _ctx, app| {
            if this.text_input.is_connected() {
                result = f(&mut this.text_input, app);
            } else {
                tracing::debug!("dropping an edit of a document that lost focus");
            }
        });
        result
    }

    fn edit(&mut self, ctx: &mut CallbackCtx, f: impl FnOnce(&mut Connection<'_>) -> Edit) -> bool {
        self.with_connected(ctx, |text_input, app| text_input.edit(app, f))
    }
}

impl InputConnection for Peer {
    fn on_create_input_connection<'local>(
        &mut self,
        ctx: &mut CallbackCtx<'_, 'local>,
        out_attrs: &EditorInfo<'local>,
    ) {
        tracing::debug!("onCreateInputConnection()");
        if let Some(app) = self.app.borrow_mut().as_mut() {
            self.text_input.connection_created(&mut **app, ctx.env, out_attrs);
        }
    }

    fn text_before_cursor<'slf>(
        &'slf mut self,
        _ctx: &mut CallbackCtx,
        n: jint,
    ) -> Option<Cow<'slf, str>> {
        tracing::debug!("getTextBeforeCursor({n})");
        text_input::owned(self.read(|c| c.text_before_cursor(n)))
    }

    fn text_after_cursor<'slf>(
        &'slf mut self,
        _ctx: &mut CallbackCtx,
        n: jint,
    ) -> Option<Cow<'slf, str>> {
        tracing::debug!("getTextAfterCursor({n})");
        text_input::owned(self.read(|c| c.text_after_cursor(n)))
    }

    fn selected_text<'slf>(&'slf mut self, _ctx: &mut CallbackCtx) -> Option<Cow<'slf, str>> {
        tracing::debug!("getSelectedText()");
        text_input::owned(self.read(|c| c.selected_text()).flatten())
    }

    fn cursor_caps_mode(&mut self, ctx: &mut CallbackCtx, req_modes: u32) -> u32 {
        tracing::debug!("getCursorCapsMode({req_modes:#x})");
        let env = &mut *ctx.env;
        self.read(|c| c.cursor_caps_mode(env, req_modes)).unwrap_or(0)
    }

    fn delete_surrounding_text(
        &mut self,
        ctx: &mut CallbackCtx,
        before_length: jint,
        after_length: jint,
    ) -> bool {
        tracing::debug!("deleteSurroundingText({before_length}, {after_length})");
        self.edit(ctx, |c| c.delete_surrounding_text(before_length, after_length))
    }

    fn delete_surrounding_text_in_code_points(
        &mut self,
        ctx: &mut CallbackCtx,
        before_length: jint,
        after_length: jint,
    ) -> bool {
        tracing::debug!("deleteSurroundingTextInCodePoints({before_length}, {after_length})");
        self.edit(ctx, |c| c.delete_surrounding_text_in_code_points(before_length, after_length))
    }

    fn set_composing_text(
        &mut self,
        ctx: &mut CallbackCtx,
        text: &str,
        new_cursor_position: jint,
    ) -> bool {
        tracing::debug!("setComposingText({} bytes, {new_cursor_position})", text.len());
        self.edit(ctx, |c| c.set_composing_text(text, new_cursor_position))
    }

    fn set_composing_region(&mut self, ctx: &mut CallbackCtx, start: jint, end: jint) -> bool {
        tracing::debug!("setComposingRegion({start}, {end})");
        self.edit(ctx, |c| c.set_composing_region(start, end))
    }

    fn finish_composing_text(&mut self, ctx: &mut CallbackCtx) -> bool {
        tracing::debug!("finishComposingText()");
        self.edit(ctx, |c| c.finish_composing_text())
    }

    fn commit_text(
        &mut self,
        ctx: &mut CallbackCtx,
        text: &str,
        new_cursor_position: jint,
    ) -> bool {
        tracing::debug!("commitText({} bytes, {new_cursor_position})", text.len());
        self.edit(ctx, |c| c.commit_text(text, new_cursor_position))
    }

    fn set_selection(&mut self, ctx: &mut CallbackCtx, start: jint, end: jint) -> bool {
        tracing::debug!("setSelection({start}, {end})");
        self.with_connected(ctx, |text_input, app| text_input.select(app, start, end))
    }

    fn perform_editor_action(&mut self, ctx: &mut CallbackCtx, editor_action: jint) -> bool {
        tracing::debug!("performEditorAction({editor_action})");
        self.with_connected(ctx, |text_input, app| {
            text_input.perform(app, |c| c.perform_editor_action(editor_action))
        })
    }

    fn perform_context_menu_action(&mut self, ctx: &mut CallbackCtx, id: jint) -> bool {
        tracing::debug!("performContextMenuAction({id:#x})");
        self.with_connected(ctx, |text_input, app| {
            text_input.perform(app, |c| c.perform_context_menu_action(id))
        })
    }

    fn begin_batch_edit(&mut self, _ctx: &mut CallbackCtx) -> bool {
        tracing::debug!("beginBatchEdit()");
        let connected = self.text_input.is_connected();
        if connected {
            self.text_input.begin_batch();
        }
        connected
    }

    fn end_batch_edit(&mut self, ctx: &mut CallbackCtx) -> bool {
        tracing::debug!("endBatchEdit()");
        self.with_connected(ctx, |text_input, _| text_input.end_batch())
    }

    fn send_key_event<'local>(
        &mut self,
        ctx: &mut CallbackCtx<'_, 'local>,
        event: &KeyEvent<'local>,
    ) -> bool {
        tracing::debug!("sendKeyEvent()");
        let key_code = event.key_code(ctx.env);
        self.on_key_event(ctx, key_code, event, true)
    }

    fn request_cursor_updates(
        &mut self,
        _ctx: &mut CallbackCtx,
        _cursor_update_mode: jint,
    ) -> bool {
        tracing::debug!("requestCursorUpdates({_cursor_update_mode})");
        false
    }

    fn close_connection(&mut self, ctx: &mut CallbackCtx) {
        tracing::debug!("closeConnection()");
        if self.text_input.connection_closed() && self.text_input.is_active() {
            self.edit(ctx, |c| c.finish_composing_text());
        }
    }
}
