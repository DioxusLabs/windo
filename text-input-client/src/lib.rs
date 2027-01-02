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
//! - [`UpdateSink`], [`PendingUpdates`]: how those reports leave a document and where they wait.
//! - [`Utf16Anchor`]: cheap offset conversion for platforms that count in UTF-16.
//! - [`WindowSpace`]: the toolkit-side wrapper that places a layout-space client in a window.
//! - [`SimpleDocument`]: a `String`-backed reference implementation.

mod client;
mod convert;
mod geometry;
mod simple;
mod types;
mod utf16;
mod window_space;

pub use client::{TextInputClient, TextInputClientExt};
pub use convert::{adjust_offset, adjust_range, clamp_range, floor_char_boundary};
pub use geometry::{Point, Rect};
pub use simple::SimpleDocument;
pub use types::{
    Affinity, AutoCapitalize, Caret, Edit, EnterKeyType, Movement, PendingUpdates, Purpose,
    RangeRect, Selection, TextAction, TextChange, TextInputTraits, TextInputUpdate, UpdateSink,
};
pub use utf16::Utf16Anchor;
pub use window_space::WindowSpace;
