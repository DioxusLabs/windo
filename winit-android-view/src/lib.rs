//! A [winit] backend that runs inside an Android `View`, built on [`android-view`].
//!
//! Unlike `winit-android` (which is built on `android-activity`), this backend has no event loop
//! thread of its own. `android-view`'s [`ViewPeer`](android_view::ViewPeer) callbacks run
//! synchronously on Android's UI thread, so the backend is *register-and-return*: the application
//! registers its handler when the view is constructed and returns, and the handler is then
//! called directly from the view's callbacks.
//!
//! This crate depends only on `winit-core`, so it can be used without the `winit` crate (which
//! unconditionally depends on `android-activity` on Android).
//!
//! # Usage
//!
//! Put a `WinitView` (`dev.dioxus.windo.WinitView`, from the Android library in this crate's `java`
//! directory, or your own subclass of it) in an
//! activity that has loaded your native library. Creating the view calls your `main`, which
//! takes the view's event loop and registers the application:
//!
//! ```ignore
//! fn main() {
//!     let event_loop = winit_android_view::EventLoop::current().unwrap();
//!     // `run_app` registers the application and returns.
//!     event_loop.run_app(Box::new(MyApp::default())).unwrap();
//! }
//!
//! // Needed in a `cdylib`, which has no `main` of its own; optional in a binary:
//! winit_android_view::android_view_main!(main);
//! ```
//!
//! `main` runs once per view, so again when the activity is recreated: process-wide setup in
//! it must tolerate being repeated.
//!
//! To bind a `RustView` subclass yourself instead, create the loop with [`EventLoop::new`] in
//! its native `newViewPeer` and return [`EventLoop::register_app`]'s result.
//!
//! # How winit's model maps onto a view
//!
//! | winit | `RustView` |
//! |---|---|
//! | `new_events(StartCause::Init)` | first view callback after registration |
//! | `resumed` / `suspended` | window visibility changes (activity started / stopped) |
//! | `can_create_surfaces` / `destroy_surfaces` | `surfaceCreated` / `surfaceDestroyed` |
//! | `SurfaceResized` | `surfaceChanged` |
//! | `RedrawRequested` | `Choreographer` frame callback, after `Window::request_redraw` |
//! | `ControlFlow::WaitUntil` | `View.postDelayed` |
//! | `ControlFlow::Poll` | one iteration per `Choreographer` frame |
//! | `EventLoopProxy::wake_up` | `Handler.post` onto the UI thread |
//!
//! Every view callback is one event loop iteration: `new_events`, the event(s), `proxy_wake_up`
//! if one is pending, then `about_to_wait`.
//!
//! [winit]: https://github.com/rust-windowing/winit
//! [`android-view`]: android_view

#![cfg(target_os = "android")]

mod entry;
mod event_loop;
mod keycodes;
mod text_input;
mod window;

pub use android_view;
pub use windo_core::{Handler, Plain};
pub use winit_core;
use winit_core::window::Window as CoreWindow;

pub use crate::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy, register_app};
pub use crate::window::Window;

/// The window as a `windo_core::Window`, if this backend created it.
///
/// `windo::create_window` uses this; applications get their windows from there.
pub fn windo_window(window: &dyn winit_core::window::Window) -> Option<&dyn windo_core::Window> {
    let window: &dyn windo_core::Window = window.cast_ref::<Window>()?;
    Some(window)
}

/// Additional methods on winit's `Window` that are specific to this backend.
pub trait WindowExtAndroidView {}

impl WindowExtAndroidView for dyn CoreWindow + '_ {}
