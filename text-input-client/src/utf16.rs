use crate::{PendingUpdates, TextInputClient};

/// A remembered pair of equal UTF-8 and UTF-16 offsets, for platform adapters that count in
/// UTF-16.
///
/// It converts between the two by scanning from the last converted offset instead of from the
/// start of the document, which makes working around the caret cheap however long the document is.
/// The adapter keeps one per document and [`update`](Self::update)s it with everything the
/// document reports.
#[derive(Clone, Copy, Debug, Default)]
pub struct Utf16Anchor {
    utf8: usize,
    utf16: usize,
}

impl Utf16Anchor {
    pub const fn new() -> Self {
        Self { utf8: 0, utf16: 0 }
    }

    /// Account for changes to the document, including the ones the adapter made.
    pub fn update(&mut self, updates: &PendingUpdates) {
        if updates.reset {
            *self = Self::new();
        }
        if let Some(change) = &updates.text {
            if change.range.start >= self.utf8 {
                return;
            }
            *self = match self.utf16.checked_add_signed(change.utf16_delta) {
                Some(utf16) if change.range.end <= self.utf8 => {
                    Self { utf8: self.utf8 - change.range.len() + change.new_len, utf16 }
                },
                _ => Self::new(),
            };
        }
    }

    /// Convert a byte offset to an offset in UTF-16 code units.
    pub fn to_utf16(&mut self, client: &dyn TextInputClient, offset: usize) -> usize {
        let offset = offset.min(client.len());
        if offset < self.utf8 / 2 {
            *self = Self::new();
        }
        let utf16 = if offset >= self.utf8 {
            self.utf16 + client.utf16_len(self.utf8..offset)
        } else {
            self.utf16 - client.utf16_len(offset..self.utf8)
        };
        let utf8 = client.offset_by_utf16(self.utf8, utf16 as isize - self.utf16 as isize);
        *self = Self { utf8, utf16 };
        utf16
    }

    /// Convert an offset in UTF-16 code units to a byte offset. One inside a surrogate pair is
    /// rounded down.
    pub fn to_utf8(&mut self, client: &dyn TextInputClient, offset: usize) -> usize {
        if offset < self.utf16 / 2 {
            *self = Self::new();
        }
        let delta = offset.min(isize::MAX as usize) as isize - self.utf16 as isize;
        let utf8 = client.offset_by_utf16(self.utf8, delta);
        let utf16 = if utf8 >= self.utf8 {
            self.utf16 + client.utf16_len(self.utf8..utf8)
        } else {
            self.utf16 - client.utf16_len(utf8..self.utf8)
        };
        *self = Self { utf8, utf16 };
        utf8
    }
}
