use crate::client::floor_offset;
use crate::{TextChange, TextInputClient, TextInputUpdate};

/// A remembered pair of equal UTF-8 and UTF-16 offsets, for platform adapters that count in
/// UTF-16.
///
/// It converts between the two by scanning from the last converted offset instead of from the
/// start of the document, which makes working around the caret cheap however long the document is.
///
/// The adapter keeps one per document and passes every report to [`update`](Self::update) as it
/// comes in, next to [`PendingUpdates::push`](crate::PendingUpdates::push). It starts over if the
/// length of the document is another one than the reports add up to.
#[derive(Clone, Copy, Debug, Default)]
pub struct Utf16Anchor {
    utf8: usize,
    utf16: usize,
    /// The length of the document that they are for.
    len: usize,
}

impl Utf16Anchor {
    pub const fn new() -> Self {
        Self { utf8: 0, utf16: 0, len: 0 }
    }

    /// Account for a report of the document, including of a change that the adapter made.
    pub fn update(&mut self, update: &TextInputUpdate) {
        match update {
            TextInputUpdate::Reset | TextInputUpdate::TextChanged(TextChange::Everything) => {
                *self = Self::new();
            },
            TextInputUpdate::TextChanged(
                change @ TextChange::Replaced { range, new_len, utf16_delta },
            ) => {
                let len = change.new_document_len(self.len);
                let utf16 = self.utf16.checked_add_signed(*utf16_delta);
                *self = match (len, utf16) {
                    (Some(len), _) if range.start >= self.utf8 => Self { len, ..*self },
                    (Some(len), Some(utf16)) if range.end <= self.utf8 => {
                        Self { utf8: self.utf8 - range.len() + new_len, utf16, len }
                    },
                    _ => Self::new(),
                };
            },
            _ => {},
        }
    }

    /// Convert a byte offset to an offset in UTF-16 code units.
    pub fn to_utf16(&mut self, client: &dyn TextInputClient, offset: usize) -> usize {
        let offset = floor_offset(client, offset);
        if offset < self.utf8 / 2 || self.len != client.len() {
            *self = Self::new();
        }
        self.move_to(client, offset)
    }

    /// Convert an offset in UTF-16 code units to a byte offset. One inside a surrogate pair is
    /// rounded down.
    pub fn to_utf8(&mut self, client: &dyn TextInputClient, offset: usize) -> usize {
        if offset < self.utf16 / 2 || self.len != client.len() {
            *self = Self::new();
        }
        let delta = offset.min(isize::MAX as usize) as isize - self.utf16 as isize;
        let utf8 = client.offset_by_utf16(self.utf8, delta);
        self.move_to(client, utf8);
        utf8
    }

    /// Returns the new UTF-16 offset.
    fn move_to(&mut self, client: &dyn TextInputClient, utf8: usize) -> usize {
        let utf16 = if utf8 >= self.utf8 {
            self.utf16.saturating_add(client.utf16_len(self.utf8..utf8))
        } else {
            self.utf16.saturating_sub(client.utf16_len(utf8..self.utf8))
        };
        *self = Self { utf8, utf16, len: client.len() };
        utf16
    }
}
