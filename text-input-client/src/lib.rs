//! A platform-neutral text input (IME) client trait.
//!
//! [`TextInputClient`] is the one interface a text editing widget implements to be driven by
//! every platform's input method framework. It has no platform or windowing dependencies, so
//! text libraries can implement it directly and windowing libraries can consume it.
//!
//! - [`TextInputClient`]: the document the system reads and edits.
//! - [`TextInputClientExt`]: the compound edits input methods make, provided for every client.
//! - [`TextInputUpdate`]: what the application tells the system when it changes the document
//!   itself.
//! - [`KeyboardRequest`], [`KeyboardState`]: showing and hiding the on-screen keyboard, and where
//!   it is.
//! - [`WindowSpace`]: the toolkit-side wrapper that places a layout-space client in a window.
//! - [`SimpleDocument`]: a `String`-backed reference implementation.

mod client;
mod convert;
mod geometry;
mod simple;
mod types;
mod window_space;

pub use client::{TextInputClient, TextInputClientExt};
pub use convert::{adjust_offset, adjust_range, clamp_range, floor_char_boundary};
pub use geometry::{Point, Rect};
pub use simple::SimpleDocument;
pub use types::{
    AutoCapitalize, EnterKeyType, KeyboardRequest, KeyboardState, Movement, Purpose, RangeRect,
    Selection, TextAction, TextInputTraits, TextInputUpdate, UpdateQueue,
};
pub use window_space::WindowSpace;

#[cfg(test)]
mod tests;
