//! Helpers for implementers.

use core::ops::Range;

/// Clamp `range` to `text` and round both ends down to `char` boundaries.
///
/// This is the tolerance [`TextInputClient`](crate::TextInputClient) methods are required to
/// have for the ranges they are given.
pub fn clamp_range(text: &str, range: Range<usize>) -> Range<usize> {
    let end = floor_char_boundary(text, range.end);
    let start = floor_char_boundary(text, range.start.min(end));
    start..end
}

/// Clamp `offset` to `text` and round it down to a `char` boundary.
pub fn floor_char_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Where `offset` ends up after `range` is replaced by `new_len` bytes.
///
/// This is the adjustment [`TextInputClient::replace`](crate::TextInputClient::replace) is
/// required to apply to the selection and the composition range:
///
/// - offsets at or before the start of `range` do not move,
/// - offsets at or after the end of `range` shift by the change in length,
/// - offsets strictly inside `range` move to the end of the inserted text.
pub fn adjust_offset(offset: usize, range: &Range<usize>, new_len: usize) -> usize {
    if offset <= range.start {
        offset
    } else if offset >= range.end {
        offset - range.len() + new_len
    } else {
        range.start + new_len
    }
}

/// [`adjust_offset`] applied to both ends of `adjusted`.
pub fn adjust_range(
    adjusted: &Range<usize>,
    replaced: &Range<usize>,
    new_len: usize,
) -> Range<usize> {
    adjust_offset(adjusted.start, replaced, new_len)..adjust_offset(adjusted.end, replaced, new_len)
}
