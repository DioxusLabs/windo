use std::borrow::Cow;
use std::ops::Range;

use crate::{
    Movement, Point, RangeRect, Rect, Selection, TextAction, TextInputTraits, TextInputUpdate,
};

/// How many bytes the default UTF-16 conversions read per [`TextInputClient::text`] call.
const SCAN_CHUNK: usize = 256;

/// A text document that the system's input method reads and edits.
///
/// This is a pull-model interface: the application owns the document and the platform adapter
/// calls into it synchronously on the UI thread, the same way Android's `InputConnection`,
/// AppKit's `NSTextInputClient`, UIKit's `UITextInput` and TSF's `ITextStoreACP` work. Push-model
/// sources (winit `Ime` events, Wayland `text-input-v3`, XIM, IMM32) are applied to it with the
/// operations in [`TextInputClientExt`].
///
/// # Offsets
///
/// All offsets are UTF-8 byte offsets into the whole document, *including* any text that is
/// currently being composed. Every method must tolerate out-of-range or mid-`char` offsets by
/// clamping to the document and rounding down to a `char` boundary (see
/// [`clamp_range`](crate::clamp_range)); it must never panic on them. Callers nevertheless pass
/// `char` boundaries whenever they can.
///
/// Platforms that count in UTF-16 code units convert through [`utf16_len`](Self::utf16_len) and
/// [`offset_by_utf16`](Self::offset_by_utf16), which are relative, so that an adapter that keeps
/// one known `(UTF-8, UTF-16)` pair near the caret never has to scan from the start of the
/// document.
///
/// # Geometry
///
/// Geometry is in physical pixels relative to the top-left corner of the window's surface.
/// Text libraries naturally implement this trait in their own layout space; a toolkit wraps
/// that implementation in [`WindowSpace`](crate::WindowSpace) to apply its offset, scroll and
/// scale. Geometry methods take `&mut self` because text libraries lay out lazily.
///
/// # Notifications
///
/// The system learns of changes by polling [`take_update`](Self::take_update). An
/// implementation records every change to what this trait exposes there, including those made
/// other than through the trait. Platform adapters drop the changes they made themselves.
pub trait TextInputClient {
    // --- Document ---

    /// The length of the document in bytes.
    fn len(&self) -> usize;

    /// Whether the document is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The text in `range`.
    fn text(&self, range: Range<usize>) -> Cow<'_, str>;

    /// The current selection.
    fn selection(&self) -> Selection;

    /// Set the selection. This does not change the composition.
    fn set_selection(&mut self, selection: Selection);

    /// The range of text currently being composed (the "marked" or "preedit" text), if any.
    fn composition(&self) -> Option<Range<usize>>;

    /// Mark `range` as the text being composed, or end composition with `None`, without changing
    /// the text or the selection. An empty range is the same as `None`.
    ///
    /// Ending a composition keeps its text; to remove it, [`replace`](Self::replace) it first.
    fn set_composition(&mut self, range: Option<Range<usize>>);

    /// Replace the text in `range` with `text`.
    ///
    /// The selection and the composition range are adjusted with
    /// [`adjust_offset`](crate::adjust_offset) so that they keep referring to the same text; a
    /// composition range that becomes empty ends the composition. Callers that want something
    /// else set them explicitly afterwards.
    fn replace(&mut self, range: Range<usize>, text: &str);

    /// The system is about to make several changes that form one logical edit.
    ///
    /// Calls nest. An implementation can defer layout, redraw and change observers until the
    /// matching [`end_batch`](Self::end_batch).
    fn begin_batch(&mut self) {}

    /// The end of a group of changes started with [`begin_batch`](Self::begin_batch).
    fn end_batch(&mut self) {}

    // --- Geometry ---

    /// Report the rectangles covering `range`, one per visual line (and per directional run,
    /// if the implementation distinguishes them), in visual order from the top.
    ///
    /// For an empty range this reports a single zero-width rectangle at the caret position. If
    /// there is no layout, nothing is reported.
    fn rects_for_range(&mut self, range: Range<usize>, sink: &mut dyn FnMut(RangeRect));

    /// The bounding rectangle of `range`. For an empty range this is the caret rectangle.
    fn rect_for_range(&mut self, range: Range<usize>) -> Option<Rect> {
        let mut bounds: Option<Rect> = None;
        self.rects_for_range(range, &mut |r| {
            bounds = Some(bounds.map_or(r.rect, |b| b.union(r.rect)));
        });
        bounds
    }

    /// The visible bounds of the text field.
    fn bounds(&mut self) -> Option<Rect> {
        None
    }

    /// The caret position closest to `point`. `None` only if there is no layout.
    ///
    /// Points outside the text are clamped; a caller that needs to know whether the point is
    /// over the field checks [`bounds`](Self::bounds).
    fn hit_test(&mut self, point: Point) -> Option<usize>;

    /// Where a caret at `from` would end up after `movement`, without moving anything.
    ///
    /// `None` means the implementation cannot answer for this movement; callers then fall back
    /// to platform string tokenizers and geometry.
    fn offset_for_movement(&mut self, from: usize, movement: Movement) -> Option<usize> {
        let _ = (from, movement);
        None
    }

    // --- Commands ---

    /// Perform an editing command. Returns `false` if the command was not handled, in which
    /// case the platform adapter lets the originating event (usually a key press) through.
    fn perform_action(&mut self, action: TextAction) -> bool;

    /// The properties of the field.
    fn traits(&self) -> TextInputTraits {
        TextInputTraits::default()
    }

    // --- Input method edits ---
    //
    // These are what push-model events translate to (winit's `Ime::Preedit`, `Ime::Commit` and
    // `Ime::DeleteSurrounding`; Wayland `text-input-v3`), and what the pull-model platforms'
    // compound calls are (`setComposingText` / `commitText` / `deleteSurroundingText` on
    // Android, `setMarkedText:` / `insertText:` on Apple platforms). The defaults are built on
    // the methods above. Override them to tell these edits apart from other replacements, for
    // example to report them as composition events.

    /// Replace the composition (or, if there is none, the selection) with `text` and mark it as
    /// being composed.
    ///
    /// `cursor` is the selection to show inside the new composition, in bytes relative to the
    /// start of `text`; `None` puts the caret at its end. Empty `text` removes the composition.
    fn set_composing_text(&mut self, text: &str, cursor: Option<Range<usize>>) {
        self.begin_batch();
        let target = self.replacement_range();
        self.replace(target.clone(), text);
        let start = target.start;
        let end = start + text.len();
        self.set_composition((!text.is_empty()).then_some(start..end));
        let selection = match cursor {
            Some(cursor) => Selection::new(
                start + cursor.start.min(text.len()),
                start + cursor.end.min(text.len()),
            ),
            None => Selection::caret(end),
        };
        self.set_selection(selection);
        self.end_batch();
    }

    /// Replace the composition (or, if there is none, the selection) with `text`, end the
    /// composition and put the caret after the inserted text.
    fn commit_text(&mut self, text: &str) {
        self.begin_batch();
        let target = self.replacement_range();
        self.replace(target.clone(), text);
        self.set_composition(None);
        self.set_selection(Selection::caret(target.start + text.len()));
        self.end_batch();
    }

    /// End the composition, keeping its text.
    fn finish_composition(&mut self) {
        self.set_composition(None);
    }

    /// End the composition, removing its text.
    fn cancel_composition(&mut self) {
        if let Some(range) = self.composition() {
            self.begin_batch();
            self.replace(range.clone(), "");
            self.set_composition(None);
            self.set_selection(Selection::caret(range.start));
            self.end_batch();
        }
    }

    /// Delete `before` bytes before and `after` bytes after the selection.
    ///
    /// Neither the selected text nor the text being composed is deleted: the lengths are
    /// measured from the ends of the range covering both. A length that would split a `char`
    /// is rounded down so that the `char` is kept.
    fn delete_surrounding(&mut self, before: usize, after: usize) {
        let mut keep = self.selection().range();
        if let Some(composition) = self.composition() {
            keep = keep.start.min(composition.start)..keep.end.max(composition.end);
        }

        let after = self.text(keep.end..keep.end.saturating_add(after)).len();
        let before = {
            let start = keep.start.saturating_sub(before);
            let text = self.text(start..keep.start);
            if text.len() > keep.start - start {
                // `start` was inside a `char`, which `text` rounded down to include.
                text.len() - text.chars().next().map_or(0, char::len_utf8)
            } else {
                text.len()
            }
        };
        if before == 0 && after == 0 {
            return;
        }

        self.begin_batch();
        // Delete the later range first so that the earlier one is not shifted.
        if after > 0 {
            self.replace(keep.end..keep.end + after, "");
        }
        if before > 0 {
            self.replace(keep.start - before..keep.start, "");
        }
        self.end_batch();
    }

    // --- Changes ---

    /// The next change to what this client reports that has not been handed out yet, oldest
    /// first, or `None` when there is none.
    ///
    /// This is how the system learns of changes: it calls this until it returns `None` whenever
    /// the application has had the chance to change something. An implementation records every
    /// change, whoever made it: [`replace`](Self::replace) records a
    /// [`TextChanged`](TextInputUpdate::TextChanged), [`set_selection`](Self::set_selection) a
    /// [`SelectionChanged`](TextInputUpdate::SelectionChanged), and so on.
    /// [`UpdateQueue`](crate::UpdateQueue) holds them. A platform adapter that edits the
    /// document itself takes and drops the changes it caused before returning.
    ///
    /// The default reports nothing, which suits a client that the system only reads right
    /// after it was told about a change in some other way.
    fn take_update(&mut self) -> Option<TextInputUpdate> {
        None
    }

    // --- UTF-16 conversion ---

    /// The number of UTF-16 code units in `range`.
    ///
    /// The default implementation scans the range. Override it if the document keeps an index.
    fn utf16_len(&self, range: Range<usize>) -> usize {
        let end = range.end.min(self.len());
        let mut pos = range.start;
        let mut units = 0;
        while pos < end {
            let chunk = self.text(pos..(pos + SCAN_CHUNK).min(end));
            if chunk.is_empty() {
                break;
            }
            units += chunk.chars().map(char::len_utf16).sum::<usize>();
            pos += chunk.len();
        }
        units
    }

    /// The byte offset that is `delta` UTF-16 code units after (or, if negative, before) the
    /// byte offset `from`, clamped to the document.
    ///
    /// If the result would fall inside a surrogate pair it is rounded down to the start of that
    /// character.
    ///
    /// The default implementation scans only the text between `from` and the result, which keeps
    /// "n units before/after the caret" queries cheap however long the document is.
    fn offset_by_utf16(&self, from: usize, delta: isize) -> usize {
        let len = self.len();
        let mut pos = from.min(len);
        let mut remaining = delta.unsigned_abs();
        if delta >= 0 {
            while remaining > 0 && pos < len {
                let chunk = self.text(pos..(pos + SCAN_CHUNK).min(len));
                if chunk.is_empty() {
                    break;
                }
                for ch in chunk.chars() {
                    if ch.len_utf16() > remaining {
                        return pos;
                    }
                    remaining -= ch.len_utf16();
                    pos += ch.len_utf8();
                    if remaining == 0 {
                        return pos;
                    }
                }
            }
        } else {
            while remaining > 0 && pos > 0 {
                let chunk = self.text(pos.saturating_sub(SCAN_CHUNK)..pos);
                if chunk.is_empty() {
                    break;
                }
                for ch in chunk.chars().rev() {
                    pos -= ch.len_utf8();
                    if ch.len_utf16() >= remaining {
                        return pos;
                    }
                    remaining -= ch.len_utf16();
                }
            }
        }
        pos
    }

    /// Convert an absolute byte offset to an absolute UTF-16 offset.
    ///
    /// The default implementation is `O(offset)`.
    fn utf8_to_utf16(&self, offset: usize) -> usize {
        self.utf16_len(0..offset)
    }

    /// Convert an absolute UTF-16 offset to an absolute byte offset.
    ///
    /// The default implementation is `O(offset)`.
    fn utf16_to_utf8(&self, offset: usize) -> usize {
        self.offset_by_utf16(0, offset.min(isize::MAX as usize) as isize)
    }
}

/// Helpers for platform adapters that only combine [`TextInputClient`] methods, so that an
/// implementation has no reason to change them.
///
/// This trait is implemented for every [`TextInputClient`].
pub trait TextInputClientExt: TextInputClient {
    /// The range that newly entered text replaces: the composition if there is one, otherwise
    /// the selection.
    fn replacement_range(&self) -> Range<usize> {
        self.composition().unwrap_or_else(|| self.selection().range())
    }

    /// [`delete_surrounding`](TextInputClient::delete_surrounding) with lengths in UTF-16 code
    /// units, as Android's `deleteSurroundingText` counts them.
    fn delete_surrounding_utf16(&mut self, before: usize, after: usize) {
        let mut keep = self.selection().range();
        if let Some(composition) = self.composition() {
            keep = keep.start.min(composition.start)..keep.end.max(composition.end);
        }
        let to_delta = |n: usize| n.min(isize::MAX as usize) as isize;
        let start = self.offset_by_utf16(keep.start, -to_delta(before));
        let end = self.offset_by_utf16(keep.end, to_delta(after));
        self.delete_surrounding(keep.start - start, end - keep.end);
    }

    /// The text before the selection, up to `max_utf16` UTF-16 code units of it.
    fn text_before_selection_utf16(&self, max_utf16: usize) -> Cow<'_, str> {
        let end = self.selection().start();
        let start = self.offset_by_utf16(end, -(max_utf16.min(isize::MAX as usize) as isize));
        self.text(start..end)
    }

    /// The text after the selection, up to `max_utf16` UTF-16 code units of it.
    fn text_after_selection_utf16(&self, max_utf16: usize) -> Cow<'_, str> {
        let start = self.selection().end();
        let end = self.offset_by_utf16(start, max_utf16.min(isize::MAX as usize) as isize);
        self.text(start..end)
    }
}

impl<C: TextInputClient + ?Sized> TextInputClientExt for C {}

/// Forward every [`TextInputClient`] method that is not geometry to `$inner`.
macro_rules! forward_document_methods {
    ($self:ident => $inner:expr) => {
        fn len(&$self) -> usize {
            $inner.len()
        }
        fn is_empty(&$self) -> bool {
            $inner.is_empty()
        }
        fn text(&$self, range: Range<usize>) -> Cow<'_, str> {
            $inner.text(range)
        }
        fn selection(&$self) -> Selection {
            $inner.selection()
        }
        fn set_selection(&mut $self, selection: Selection) {
            $inner.set_selection(selection)
        }
        fn composition(&$self) -> Option<Range<usize>> {
            $inner.composition()
        }
        fn set_composition(&mut $self, range: Option<Range<usize>>) {
            $inner.set_composition(range)
        }
        fn replace(&mut $self, range: Range<usize>, text: &str) {
            $inner.replace(range, text)
        }
        fn begin_batch(&mut $self) {
            $inner.begin_batch()
        }
        fn end_batch(&mut $self) {
            $inner.end_batch()
        }
        fn offset_for_movement(&mut $self, from: usize, movement: Movement) -> Option<usize> {
            $inner.offset_for_movement(from, movement)
        }
        fn perform_action(&mut $self, action: TextAction) -> bool {
            $inner.perform_action(action)
        }
        fn traits(&$self) -> TextInputTraits {
            $inner.traits()
        }
        fn set_composing_text(&mut $self, text: &str, cursor: Option<Range<usize>>) {
            $inner.set_composing_text(text, cursor)
        }
        fn commit_text(&mut $self, text: &str) {
            $inner.commit_text(text)
        }
        fn finish_composition(&mut $self) {
            $inner.finish_composition()
        }
        fn cancel_composition(&mut $self) {
            $inner.cancel_composition()
        }
        fn delete_surrounding(&mut $self, before: usize, after: usize) {
            $inner.delete_surrounding(before, after)
        }
        fn utf16_len(&$self, range: Range<usize>) -> usize {
            $inner.utf16_len(range)
        }
        fn offset_by_utf16(&$self, from: usize, delta: isize) -> usize {
            $inner.offset_by_utf16(from, delta)
        }
        fn utf8_to_utf16(&$self, offset: usize) -> usize {
            $inner.utf8_to_utf16(offset)
        }
        fn utf16_to_utf8(&$self, offset: usize) -> usize {
            $inner.utf16_to_utf8(offset)
        }
    };
}
pub(crate) use forward_document_methods;

macro_rules! forward_all {
    ($ty:ty) => {
        impl<C: TextInputClient + ?Sized> TextInputClient for $ty {
            forward_document_methods!(self => (**self));

            fn rects_for_range(&mut self, range: Range<usize>, sink: &mut dyn FnMut(RangeRect)) {
                (**self).rects_for_range(range, sink)
            }
            fn rect_for_range(&mut self, range: Range<usize>) -> Option<Rect> {
                (**self).rect_for_range(range)
            }
            fn take_update(&mut self) -> Option<TextInputUpdate> {
                (**self).take_update()
            }
            fn bounds(&mut self) -> Option<Rect> {
                (**self).bounds()
            }
            fn hit_test(&mut self, point: Point) -> Option<usize> {
                (**self).hit_test(point)
            }
        }
    };
}
forward_all!(&mut C);
forward_all!(Box<C>);
