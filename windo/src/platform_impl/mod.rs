#[cfg(android_platform)]
pub(crate) use windo_android as platform;
#[cfg(macos_platform)]
pub(crate) use windo_appkit as platform;
#[cfg(any(x11_platform, wayland_platform))]
mod linux;
#[cfg(android_view_platform)]
#[path = "android_view.rs"]
mod platform;
#[cfg(orbital_platform)]
pub(crate) use windo_orbital as platform;
#[cfg(ios_platform)]
pub(crate) use windo_uikit as platform;
#[cfg(web_platform)]
pub(crate) use windo_web as platform;
#[cfg(windows_platform)]
pub(crate) use windo_win32 as platform;

#[cfg(any(x11_platform, wayland_platform))]
use self::linux as platform;
#[allow(unused_imports)]
pub use self::platform::*;

#[cfg(not(builtin_platform))]
#[path = "external.rs"]
mod platform;

#[cfg(all(builtin_platform, not(any(x11_platform, wayland_platform, android_view_platform))))]
pub(crate) fn create_event_loop(
    attributes: &mut PlatformSpecificEventLoopAttributes,
) -> Result<Box<dyn windo_core::event_loop::EventLoopProvider>, windo_core::error::EventLoopError> {
    // Certain platforms accept an immutable reference in their API.
    #[allow(clippy::unnecessary_mut_passed)]
    Ok(Box::new(platform::EventLoop::new(attributes)?))
}
