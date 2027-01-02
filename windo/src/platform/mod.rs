//! # Platform implementations
//!
//! This module re-exports the platform-specific implementation crates that are used by default in
//! Windo.
//!
//! Only the crates / modules corresponding to the platform you're compiling to will be available.
//!
//! | Platform | Crate | Module |
//! | -------- | ----- | ------ |
#![doc = concat!("| Android | [`windo-android`](https://docs.rs/windo-android/", env!("CARGO_PKG_VERSION"), "/) | `windo::platform::android` |")]
#![doc = concat!("| Android (`android-view` feature) | [`windo-android-view`](https://docs.rs/windo-android-view/", env!("CARGO_PKG_VERSION"), "/) | `windo::platform::android_view` |")]
#![doc = concat!("| macOS | [`windo-appkit`](https://docs.rs/windo-appkit/", env!("CARGO_PKG_VERSION"), "/) | `windo::platform::macos` |")]
#![doc = concat!("| Redox | [`windo-orbital`](https://docs.rs/windo-orbital/", env!("CARGO_PKG_VERSION"), "/) | `windo::platform::orbital` |")]
#![doc = concat!("| iOS/visionOS/tvOS/Mac Catalyst | [`windo-uikit`](https://docs.rs/windo-uikit/", env!("CARGO_PKG_VERSION"), "/) | `windo::platform::ios` |")]
#![doc = concat!("| Wayland | [`windo-wayland`](https://docs.rs/windo-wayland/", env!("CARGO_PKG_VERSION"), "/) | `windo::platform::wayland` |")]
#![doc = concat!("| Web | [`windo-web`](https://docs.rs/windo-web/", env!("CARGO_PKG_VERSION"), "/) | `windo::platform::web` |")]
#![doc = concat!("| Windows | [`windo-win32`](https://docs.rs/windo-win32/", env!("CARGO_PKG_VERSION"), "/) | `windo::platform::windows` |")]
#![doc = concat!("| X11 | [`windo-x11`](https://docs.rs/windo-x11/", env!("CARGO_PKG_VERSION"), "/) | `windo::platform::x11` |")]
//! ## Common modules
//!
//! Furthermore, we provide two modules for common functionality:
//! - `scancode`, available on Windows, macOS, Wayland and X11.
//! - `startup_notify`, available on Wayland and X11.

#[cfg(android_platform)]
pub use windo_android as android;
#[cfg(android_view_platform)]
pub use windo_android_view as android_view;
#[cfg(macos_platform)]
pub use windo_appkit as macos;
#[cfg(orbital_platform)]
pub use windo_orbital as orbital;
#[cfg(ios_platform)]
pub use windo_uikit as ios;
#[cfg(wayland_platform)]
pub use windo_wayland as wayland;
#[cfg(web_platform)]
pub use windo_web as web;
#[cfg(windows_platform)]
pub use windo_win32 as windows;
#[cfg(x11_platform)]
pub use windo_x11 as x11;

#[cfg(any(windows_platform, macos_platform, x11_platform, wayland_platform, docsrs))]
pub mod scancode;
#[cfg(any(x11_platform, wayland_platform, docsrs))]
pub mod startup_notify;
