//! The event loop of an Android `View`, which the view creates before calling the application.

use windo_core::error::{EventLoopError, NotSupportedError};
use windo_core::event_loop::EventLoopProvider;

#[derive(Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct PlatformSpecificEventLoopAttributes;

pub(crate) fn create_event_loop(
    _: &mut PlatformSpecificEventLoopAttributes,
) -> Result<Box<dyn EventLoopProvider>, EventLoopError> {
    match windo_android_view::EventLoop::current() {
        Some(event_loop) => Ok(Box::new(event_loop)),
        None => Err(NotSupportedError::new(
            "The event loop can only be created once per `RustView`, in the `main` that it calls",
        )
        .into()),
    }
}
