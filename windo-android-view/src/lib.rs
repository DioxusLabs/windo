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
mod text_input;
mod window;

pub use android_view;
pub use windo_core;

pub use crate::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy, register_app};
pub use crate::window::Window;
