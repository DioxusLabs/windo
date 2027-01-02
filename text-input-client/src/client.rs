use std::borrow::Cow;
use std::ops::Range;

use crate::{
    Caret, Edit, Movement, Point, RangeRect, Rect, Selection, TextAction, TextChange,
    TextInputTraits, UpdateSink, floor_char_boundary,
};

/// How many bytes the default UTF-16 conversions read per [`TextInputClient::text`] call.
const SCAN_CHUNK: usize = 256;

/// A text document that the system's input method reads and edits.
///
/// This is a pull-model interface: the application owns the document and the platform adapter
/// calls into it synchronously on the UI thread, the same way Android's `InputConnection`,
/// AppKit's `NSTextInputClient`, UIKit's `UITextInput` and TSF's `ITextStoreACP` work. Push-model
/// sources (Windo `Ime` events, Wayland `text-input-v3`, XIM, IMM32) are applied to it with the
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
/// Whoever consumes the client defines the space its geometry is in; a windowing library asks
/// for positions in the window. Text libraries naturally implement this trait in their own layout
/// space; a toolkit wraps that implementation in [`WindowSpace`](crate::WindowSpace) to apply its
/// offset, scroll and scale. Geometry methods take `&mut self` because text libraries lay out
/// lazily.
///
/// # Notifications
///
/// The system does not watch the document: it is told of every change to what this trait
/// exposes with a [`TextInputUpdate`](crate::TextInputUpdate), including changes made other than
/// through the trait. An implementation typically reports them to an
/// [`UpdateSink`](crate::UpdateSink) that the application connects to its window. Platform adapters
/// recognise the reports of the changes they made themselves, see
/// [`PendingUpdates::acknowledge`](crate::PendingUpdates::acknowledge).
///
/// # Compound edits
///
/// Input methods edit with the primitives here: [`replace`](Self::replace),
/// [`set_composition`](Self::set_composition) and [`set_selection`](Self::set_selection). What
/// they combine them to is in [`TextInputClientExt`] and can't be overridden, because platforms
/// differ in which combinations they use. To tell the edits of an input method apart, or to report
/// them as composition events, compare [`composition`](Self::composition) at
/// [`begin_batch`](Self::begin_batch) and [`end_batch`](Self::end_batch).
///
/// # Panics
///
/// Platform adapters call the client from functions that the system calls, which can't unwind. A
/// panic in a client aborts the process.
///
/// # Wrappers
///
/// A client that wraps another has to forward every method, including the ones with a default:
/// the default would silently replace what the wrapped client does. Put
/// `#[deny(clippy::missing_trait_methods)]` on the implementation to have that checked.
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

    /// Set the selection, including the [affinity](crate::Affinity) of its caret. This does not
    /// change the composition.
    ///
    /// Input methods know only offsets. For a selection that comes from one, use
    /// [`TextInputClientExt::set_selection_offsets`].
    fn set_selection(&mut self, selection: Selection);

    /// The range of text currently being composed (the "marked" or "preedit" text), if any.
    fn composition(&self) -> Option<Range<usize>>;

    /// Mark `range` as the text being composed, or end composition with `None`, without changing
    /// the text or the selection. An empty range is the same as `None`.
    ///
    /// Ending a composition keeps its text; to remove it, [`replace`](Self::replace) it first.
    /// A change is reported as
    /// [`CompositionChanged`](crate::TextInputUpdate::CompositionChanged).
    fn set_composition(&mut self, range: Option<Range<usize>>);

    /// Replace the text in `range` with `text`.
    ///
    /// Exactly that range: it can start or end anywhere between two `char`s, also inside a
    /// grapheme cluster, such as between a letter and its combining accent. A document that can't
    /// do that returns `false` without having changed anything.
    ///
    /// The selection and the composition range are adjusted with
    /// [`adjust_offset`](crate::adjust_offset) so that they keep referring to the same text; a
    /// composition range that becomes empty ends the composition. The caret keeps its affinity.
    /// Callers that want something else set them explicitly afterwards.
    ///
    /// Returns whether the document did just that. One that refuses the edit, for example because
    /// it is [read-only](TextInputTraits::read_only), or that inserts something else, returns
    /// `false`. It then has the selection where it wants it, and the caller does not move it.
    ///
    /// The change is reported as [`TextChange::new`] with the clamped start of `range` and the
    /// replaced and the inserted text, or with only the part of these that differs; if there is no
    /// difference, the report can be left out. Anything else is taken for a different edit than the
    /// one that was asked for, which costs the input method its state.
    fn replace(&mut self, range: Range<usize>, text: &str) -> bool;

    /// The system is about to make several changes that form one logical edit.
    ///
    /// Calls nest. An implementation can defer layout, redraw and change observers until the
    /// matching [`end_batch`](Self::end_batch), but not its reports to the
    /// [`UpdateSink`](crate::UpdateSink): each change is reported before the method that makes it
    /// returns.
    ///
    /// A document that filters or reformats what is typed best does so in `end_batch`, and only
    /// while nothing is being composed: an input method can't go on with a composition that is
    /// changed under it.
    fn begin_batch(&mut self) {}

    /// The end of a group of changes started with [`begin_batch`](Self::begin_batch).
    fn end_batch(&mut self) {}

    /// Report changes to `sink` from now on, instead of where they went before.
    fn set_update_sink(&mut self, sink: UpdateSink) {
        let _ = sink;
    }

    // --- Geometry ---

    /// Report the rectangles covering `range`, one per visual line (and per directional run,
    /// if the implementation distinguishes them), in visual order from the top.
    ///
    /// For an empty range this reports a single zero-width rectangle, where a caret that belongs
    /// to the text after it is drawn; see [`caret_rect`](Self::caret_rect) for others. If there is
    /// no layout, nothing is reported.
    fn rects_for_range(&mut self, range: Range<usize>, sink: &mut dyn FnMut(RangeRect));

    /// The bounding rectangle of `range`. For an empty range this is the caret rectangle.
    fn rect_for_range(&mut self, range: Range<usize>) -> Option<Rect> {
        let mut bounds: Option<Rect> = None;
        self.rects_for_range(range, &mut |r| {
            bounds = Some(bounds.map_or(r.rect, |b| b.union(r.rect)));
        });
        bounds
    }

    /// The rectangle of a caret, which may have no width.
    ///
    /// The default ignores the [affinity](crate::Affinity).
    fn caret_rect(&mut self, caret: Caret) -> Option<Rect> {
        self.rect_for_range(caret.offset..caret.offset)
    }

    /// The visible bounds of the text field.
    fn bounds(&mut self) -> Option<Rect> {
        None
    }

    /// The caret position closest to `point`. `None` only if there is no layout.
    ///
    /// Points outside the text are clamped; a caller that needs to know whether the point is
    /// over the field checks [`bounds`](Self::bounds).
    fn hit_test(&mut self, point: Point) -> Option<Caret>;

    /// Where a caret at `from` would end up after `movement`, without moving anything.
    ///
    /// `None` means the implementation cannot answer for this movement; callers then fall back
    /// to platform string tokenizers and geometry.
    fn offset_for_movement(&mut self, from: Caret, movement: Movement) -> Option<Caret> {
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

    // --- UTF-16 conversion ---

    /// The number of UTF-16 code units in `range`.
    ///
    /// The default implementation scans the range. Override it if the document keeps an index.
    fn utf16_len(&self, range: Range<usize>) -> usize {
        let end = range.end.min(self.len());
        let start = range.start.min(end);
        let mut pos = floor_offset(self, start);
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
        let mut pos = floor_offset(self, from);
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

/// Helpers for platform adapters that only combine [`TextInputClient`] methods: the edits that
/// input methods make, and ways to read the text around the selection.
///
/// The edits are what push-model events translate to (Windo's `Ime` events, Wayland
/// `text-input-v3`) and what the compound calls of pull-model platforms are (`setComposingText` and
/// `commitText` on Android, `setMarkedText:` and `insertText:` on Apple platforms). Each returns
/// the [`Edit`] it asked the document for.
///
/// This trait is implemented for every [`TextInputClient`].
pub trait TextInputClientExt: TextInputClient {
    /// The range that newly entered text replaces: the composition if there is one, otherwise
    /// the selection.
    fn replacement_range(&self) -> Range<usize> {
        self.composition().unwrap_or_else(|| self.selection().range())
    }

    /// Replace the composition (or, if there is none, the selection) with `text` and mark it as
    /// being composed. See [`compose_in`](Self::compose_in).
    fn set_composing_text(&mut self, text: &str, cursor: Option<Range<usize>>) -> Edit {
        self.compose_in(self.replacement_range(), text, cursor)
    }

    /// Replace `target` with `text` and mark it as being composed.
    ///
    /// `cursor` is the selection to show inside the new composition, in bytes relative to the
    /// start of `text`; `None` puts the caret at its end. Empty `text` ends the composition.
    ///
    /// There is no way to say that the caret should be hidden while composing.
    fn compose_in(
        &mut self,
        target: Range<usize>,
        text: &str,
        cursor: Option<Range<usize>>,
    ) -> Edit {
        let target = clamp_to_document(self, target);
        let (start, len) = (target.start, text.len());
        let composition = (!text.is_empty()).then_some(start..start + len);
        let selection = match cursor {
            Some(cursor) => {
                let offset = |offset| start + floor_char_boundary(text, offset);
                Selection::new(offset(cursor.start), offset(cursor.end))
            },
            None => Selection::caret(start + len),
        };
        self.edit(target, text, selection, composition)
    }

    /// Replace the composition (or, if there is none, the selection) with `text`, end the
    /// composition and put the caret after the inserted text.
    fn commit_text(&mut self, text: &str) -> Edit {
        self.commit_in(self.replacement_range(), text)
    }

    /// Replace `target` with `text`, end the composition and put the caret after the inserted
    /// text.
    fn commit_in(&mut self, target: Range<usize>, text: &str) -> Edit {
        let target = clamp_to_document(self, target);
        let caret = target.start + text.len();
        self.edit(target, text, Selection::caret(caret), None)
    }

    /// Set the selection to the offsets an input method asks for.
    ///
    /// A caret that is at `focus` already stays on the line it is on: its
    /// [affinity](crate::Affinity) is kept. Elsewhere the caret belongs to the text after it.
    fn set_selection_offsets(&mut self, anchor: usize, focus: usize) {
        let current = self.selection();
        let mut selection = Selection::new(anchor, focus);
        if current.focus == focus {
            selection.affinity = current.affinity;
        }
        self.set_selection(selection);
    }

    /// Replace `target` with `text`, then set the selection and the composition, in the document
    /// as it is after that. The caret keeps the [affinity](crate::Affinity) it had; the one of
    /// `selection` is ignored.
    ///
    /// If the document does not [accept](Edit::accepted) the replacement, the offsets mean
    /// nothing in it. The selection is left alone then, and so is the composition, except that it
    /// ends if that was asked for.
    fn edit(
        &mut self,
        target: Range<usize>,
        text: &str,
        selection: Selection,
        composition: Option<Range<usize>>,
    ) -> Edit {
        let target = clamp_to_document(self, target);
        let old_len = self.len();
        let selection = selection.with_affinity(self.selection().affinity);
        self.begin_batch();
        let change = (!target.is_empty() || !text.is_empty())
            .then(|| TextChange::new(target.start, &self.text(target.clone()), text));
        let accepted = change.is_none() || replace_exactly(self, target, text);
        if (accepted || composition.is_none()) && self.composition() != composition {
            self.set_composition(composition.clone());
        }
        if accepted {
            self.set_selection(selection);
        }
        self.end_batch();
        Edit { accepted, old_len, text: change, inserted: text.to_owned(), selection, composition }
    }

    /// End the composition, keeping its text.
    fn finish_composition(&mut self) -> Edit {
        if self.composition().is_some() {
            self.set_composition(None);
        }
        unchanged(self)
    }

    /// End the composition, removing its text.
    fn cancel_composition(&mut self) -> Edit {
        match self.composition() {
            Some(range) => self.commit_in(range, ""),
            None => unchanged(self),
        }
    }

    /// Delete `before` bytes before and `after` bytes after the selection.
    ///
    /// Neither the selected text nor the text being composed is deleted: the lengths are
    /// measured from the ends of the range covering both. A length that would split a `char`
    /// is rounded down so that the `char` is kept.
    fn delete_surrounding(&mut self, before: usize, after: usize) -> Edit {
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
        let (selection, composition) = (self.selection(), self.composition());
        if before == 0 && after == 0 {
            return unchanged(self);
        }

        // Deleting on both sides counts as one change that covers what is between.
        let inserted = if before > 0 && after > 0 {
            self.text(keep.clone()).into_owned()
        } else {
            String::new()
        };
        let old_len = self.len();
        let mut change: Option<TextChange> = None;
        let mut accepted = true;
        self.begin_batch();
        // Delete the later range first so that the earlier one is not shifted.
        if after > 0 {
            let range = keep.end..keep.end + after;
            change = Some(TextChange::new(range.start, &self.text(range.clone()), ""));
            accepted = replace_exactly(self, range, "");
        }
        if before > 0 && accepted {
            let range = keep.start - before..keep.start;
            let removed = TextChange::new(range.start, &self.text(range.clone()), "");
            change = Some(change.map_or(removed.clone(), |change| change.then(&removed)));
            accepted = replace_exactly(self, range, "");
        }
        self.end_batch();
        let selection = Selection::new(selection.anchor - before, selection.focus - before)
            .with_affinity(selection.affinity);
        let composition = composition.map(|range| range.start - before..range.end - before);
        Edit { accepted, old_len, text: change, inserted, selection, composition }
    }

    /// [`delete_surrounding`](Self::delete_surrounding) with lengths in UTF-16 code units, as
    /// Android's `deleteSurroundingText` counts them. A length that would split a surrogate pair is
    /// rounded down so that the `char` is kept.
    fn delete_surrounding_utf16(&mut self, before: usize, after: usize) -> Edit {
        let mut keep = self.selection().range();
        if let Some(composition) = self.composition() {
            keep = keep.start.min(composition.start)..keep.end.max(composition.end);
        }
        let start = start_within_utf16(self, keep.start, before);
        let end = self.offset_by_utf16(keep.end, after.min(isize::MAX as usize) as isize);
        self.delete_surrounding(keep.start - start, end - keep.end)
    }

    /// The text before the selection, up to `max_utf16` UTF-16 code units of it.
    fn text_before_selection_utf16(&self, max_utf16: usize) -> Cow<'_, str> {
        let end = self.selection().start();
        self.text(start_within_utf16(self, end, max_utf16)..end)
    }

    /// The text after the selection, up to `max_utf16` UTF-16 code units of it.
    fn text_after_selection_utf16(&self, max_utf16: usize) -> Cow<'_, str> {
        let start = self.selection().end();
        let end = self.offset_by_utf16(start, max_utf16.min(isize::MAX as usize) as isize);
        self.text(start..end)
    }
}

impl<C: TextInputClient + ?Sized> TextInputClientExt for C {}

/// Clamp `offset` to the document and round it down to a `char` boundary.
pub(crate) fn floor_offset<C: TextInputClient + ?Sized>(client: &C, offset: usize) -> usize {
    let mut offset = offset.min(client.len());
    // `text` rounds both ends down, so the byte before an offset is only there at a boundary.
    while offset > 0 && client.text(offset - 1..offset).is_empty() {
        offset -= 1;
    }
    offset
}

/// [`floor_offset`] for both ends of `range`, as [`clamp_range`](crate::clamp_range) does it.
fn clamp_to_document<C: TextInputClient + ?Sized>(client: &C, range: Range<usize>) -> Range<usize> {
    let end = floor_offset(client, range.end);
    floor_offset(client, range.start.min(end))..end
}

/// The start of the longest text that ends at `end` and has at most `max` UTF-16 code units.
fn start_within_utf16<C: TextInputClient + ?Sized>(client: &C, end: usize, max: usize) -> usize {
    let start = client.offset_by_utf16(end, -(max.min(isize::MAX as usize) as isize));
    if client.utf16_len(start..end) <= max {
        return start;
    }
    // The limit is inside a surrogate pair, which `offset_by_utf16` rounded down to include.
    start + client.text(start..end).chars().next().map_or(0, char::len_utf8)
}

/// [`TextInputClient::replace`], not taking the document's word for it. `range` is clamped.
fn replace_exactly<C: TextInputClient + ?Sized>(
    client: &mut C,
    range: Range<usize>,
    text: &str,
) -> bool {
    let expected = client.len() - range.len() + text.len();
    client.replace(range, text) && client.len() == expected
}

/// An edit that leaves the document as it is.
fn unchanged<C: TextInputClient + ?Sized>(client: &C) -> Edit {
    Edit {
        accepted: true,
        old_len: client.len(),
        text: None,
        inserted: String::new(),
        selection: client.selection(),
        composition: client.composition(),
    }
}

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
        fn replace(&mut $self, range: Range<usize>, text: &str) -> bool {
            $inner.replace(range, text)
        }
        fn begin_batch(&mut $self) {
            $inner.begin_batch()
        }
        fn end_batch(&mut $self) {
            $inner.end_batch()
        }
        fn offset_for_movement(&mut $self, from: Caret, movement: Movement) -> Option<Caret> {
            $inner.offset_for_movement(from, movement)
        }
        fn perform_action(&mut $self, action: TextAction) -> bool {
            $inner.perform_action(action)
        }
        fn traits(&$self) -> TextInputTraits {
            $inner.traits()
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
        #[deny(clippy::missing_trait_methods)]
        impl<C: TextInputClient + ?Sized> TextInputClient for $ty {
            forward_document_methods!(self => (**self));

            fn rects_for_range(&mut self, range: Range<usize>, sink: &mut dyn FnMut(RangeRect)) {
                (**self).rects_for_range(range, sink)
            }
            fn rect_for_range(&mut self, range: Range<usize>) -> Option<Rect> {
                (**self).rect_for_range(range)
            }
            fn caret_rect(&mut self, caret: Caret) -> Option<Rect> {
                (**self).caret_rect(caret)
            }
            fn set_update_sink(&mut self, sink: UpdateSink) {
                (**self).set_update_sink(sink)
            }
            fn bounds(&mut self) -> Option<Rect> {
                (**self).bounds()
            }
            fn hit_test(&mut self, point: Point) -> Option<Caret> {
                (**self).hit_test(point)
            }
        }
    };
}
forward_all!(&mut C);
forward_all!(Box<C>);
