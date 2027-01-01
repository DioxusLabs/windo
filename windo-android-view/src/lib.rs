//! A [windo] backend that runs inside an Android `View`, built on [`android-view`].
//!
//! Unlike `windo-android` (which is built on `android-activity`), this backend has no event loop
//! thread of its own. `android-view`'s [`ViewPeer`](android_view::ViewPeer) callbacks run
//! synchronously on Android's UI thread, so the backend is *register-and-return*: the application
//! registers its handler when the view is constructed and returns, and the handler is then
//! called directly from the view's callbacks.
//!
//! Applications normally use it through `windo`'s `android-view` feature, which re-exports this
//! crate as `windo::platform::android_view`. It depends only on `windo-core`, so it can also be
//! used without `windo`.
//!
//! # Usage
//!
//! Put a `RustView` (`com.nicoburns.rustview.RustView`, from `android-view`'s Java
//! library) in an activity that has loaded your native library. Creating the view calls your
//! `main`, which takes the view's event loop and registers the application:
//!
//! ```ignore
//! fn main() {
//!     let event_loop = windo::event_loop::EventLoop::new().unwrap();
//!     // `run_app` registers the application and returns.
//!     event_loop.run_app(Box::new(MyApp::default())).unwrap();
//! }
//!
//! // Needed in a `cdylib`, which has no `main` of its own; optional in a binary:
//! windo::platform::android_view::android_view_main!(main);
//! ```
//!
//! Without `windo`, use [`EventLoop::current`] and [`android_view_main!`] instead.
//!
//! `main` runs once per view, so again when the activity is recreated: process-wide setup in
//! it must tolerate being repeated.
//!
//! When the system switches between light and dark mode, Android recreates the activity unless
//! `android:configChanges` in its manifest includes `uiMode`. `ThemeChanged` is only delivered if
//! it does; otherwise the new view starts out with the new theme.
//!
//! This crate implements the `RustView` class itself, so the application shouldn't. Views
//! that aren't driven by windo need their own `AbstractRustView` subclass; see
//! [`android_view::register_view_class`].
//!
//! To bind an `AbstractRustView` subclass to windo yourself, create the loop with
//! [`EventLoop::new`] in its native `newViewPeer` and return [`EventLoop::register_app`]'s result.
//!
//! # How windo's model maps onto a view
//!
//! | windo | `RustView` |
//! |---|---|
//! | `new_events(StartCause::Init)` | first view callback after registration |
//! | `resumed` / `suspended` | window visibility changes (activity started / stopped) |
//! | `can_create_surfaces` / `destroy_surfaces` | `surfaceCreated` / `surfaceDestroyed` |
//! | `SurfaceResized` | `surfaceChanged` |
//! | `ThemeChanged` | night mode changes in `onConfigurationChanged` |
//! | `RedrawRequested` | `Choreographer` frame callback, after `Window::request_redraw` |
//! | `ControlFlow::WaitUntil` | `View.postDelayed` |
//! | `ControlFlow::Poll` | one iteration per `Choreographer` frame |
//! | `EventLoopProxy::wake_up` | `Handler.post` onto the UI thread |
//!
//! Every view callback is one event loop iteration: `new_events`, the event(s), `proxy_wake_up`
//! if one is pending, then `about_to_wait`.
//!
//! [windo]: https://github.com/DioxusLabs/windo
//! [`android-view`]: android_view

#![cfg(target_os = "android")]

mod entry;
mod event_loop;
mod keycodes;
mod window;

pub use android_view;
pub use windo_core;
use windo_core::application::ApplicationHandler;
use windo_core::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use windo_core::event_loop::ActiveEventLoop as CoreActiveEventLoop;
use windo_core::window::{Window as CoreWindow, WindowId};

pub use crate::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy, register_app};
pub use crate::window::Window;

/// The handler trait this backend drives: windo's [`ApplicationHandler`] plus the extra
/// functionality that windo does not (yet) expose.
///
/// The name is a placeholder.
///
/// A blanket impl for all `ApplicationHandler`s is not possible without specialization, so plain
/// windo applications are wrapped in [`Plain`], and applications that want the extended
/// functionality implement this trait themselves.
pub trait OurHandler: ApplicationHandler {
    // SEAM (IME track): the pull-model text input client is exposed here, and the backend's
    // `ViewPeer::as_input_connection` (see `event_loop.rs`) adapts it to
    // `android_view::InputConnection`:
    //
    // fn text_input(&mut self, window: WindowId) -> Option<&mut dyn TextInputClient> {
    //     None
    // }
}

/// Adapts a plain windo [`ApplicationHandler`] to [`OurHandler`], with all of the extended
/// functionality left at its defaults.
#[derive(Debug, Default, Clone, Copy)]
pub struct Plain<A>(pub A);

impl<A: ApplicationHandler> OurHandler for Plain<A> {}

#[deny(clippy::missing_trait_methods)]
impl<A: ApplicationHandler> ApplicationHandler for Plain<A> {
    #[inline]
    fn new_events(&mut self, event_loop: &dyn CoreActiveEventLoop, cause: StartCause) {
        self.0.new_events(event_loop, cause);
    }

    #[inline]
    fn resumed(&mut self, event_loop: &dyn CoreActiveEventLoop) {
        self.0.resumed(event_loop);
    }

    #[inline]
    fn can_create_surfaces(&mut self, event_loop: &dyn CoreActiveEventLoop) {
        self.0.can_create_surfaces(event_loop);
    }

    #[inline]
    fn proxy_wake_up(&mut self, event_loop: &dyn CoreActiveEventLoop) {
        self.0.proxy_wake_up(event_loop);
    }

    #[inline]
    fn window_event(
        &mut self,
        event_loop: &dyn CoreActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        self.0.window_event(event_loop, window_id, event);
    }

    #[inline]
    fn device_event(
        &mut self,
        event_loop: &dyn CoreActiveEventLoop,
        device_id: Option<DeviceId>,
        event: DeviceEvent,
    ) {
        self.0.device_event(event_loop, device_id, event);
    }

    #[inline]
    fn about_to_wait(&mut self, event_loop: &dyn CoreActiveEventLoop) {
        self.0.about_to_wait(event_loop);
    }

    #[inline]
    fn suspended(&mut self, event_loop: &dyn CoreActiveEventLoop) {
        self.0.suspended(event_loop);
    }

    #[inline]
    fn destroy_surfaces(&mut self, event_loop: &dyn CoreActiveEventLoop) {
        self.0.destroy_surfaces(event_loop);
    }

    #[inline]
    fn memory_warning(&mut self, event_loop: &dyn CoreActiveEventLoop) {
        self.0.memory_warning(event_loop);
    }

    #[inline]
    fn macos_handler(
        &mut self,
    ) -> Option<&mut dyn windo_core::application::macos::ApplicationHandlerExtMacOS> {
        self.0.macos_handler()
    }
}

/// Additional methods on windo's `Window` that are specific to this backend.
pub trait WindowExtAndroidView {
    // SEAM (IME track): app -> system text input notifications ("text / selection / geometry
    // changed") go here. They should be queued with `Shared::request` (see `window.rs`) so that
    // the corresponding `InputMethodManager` calls are made outside of the handler callback.
}

impl WindowExtAndroidView for dyn CoreWindow + '_ {}
