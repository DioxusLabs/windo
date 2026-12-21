//! [`TextInputClient`] for Parley's [`PlainEditor`].
//!
//! [`PlainEditorClient`] bundles an editor with the font and layout contexts it needs to
//! re-layout after an edit. Each of the three can be owned or borrowed:
//!
//! - an application that needs a long-lived `&mut dyn TextInputClient` (which is what the windowing
//!   layer asks for) stores a `PlainEditorClient<T>` that owns all three;
//! - a toolkit that shares its contexts between widgets builds a short-lived `PlainEditorClient<T,
//!   &mut PlainEditor<T>, &mut FontContext, &mut LayoutContext<T>>`.
//!
//! Geometry is reported in the editor's layout space. Wrap the client in
//! [`text_input_client::WindowSpace`] to place it in a window.

#![cfg_attr(test, allow(clippy::disallowed_macros))]

use std::borrow::{BorrowMut, Cow};
use std::marker::PhantomData;
use std::ops::Range;

use parley::{
    Affinity, Brush, Cursor, FontContext, LayoutContext, PlainEditor, PlainEditorDriver,
    Selection as ParleySelection,
};
use text_input_client::{
    Movement, Point, RangeRect, Rect, Selection, TextAction, TextInputClient, TextInputTraits,
    TextInputUpdate, UpdateSink, adjust_offset, adjust_range, clamp_range, floor_char_boundary,
};

/// A [`PlainEditor`] together with the contexts it lays out with, as a [`TextInputClient`].
///
/// See the [crate documentation](crate) for the owned and borrowed forms.
pub struct PlainEditorClient<T, E = PlainEditor<T>, F = FontContext, L = LayoutContext<T>>
where
    T: Brush,
{
    editor: E,
    font_cx: F,
    layout_cx: L,
    traits: TextInputTraits,
    updates: UpdateSink,
    brush: PhantomData<T>,
}

impl<T, E, F, L> PlainEditorClient<T, E, F, L>
where
    T: Brush,
    E: BorrowMut<PlainEditor<T>>,
    F: BorrowMut<FontContext>,
    L: BorrowMut<LayoutContext<T>>,
{
    pub fn new(editor: E, font_cx: F, layout_cx: L) -> Self {
        Self {
            editor,
            font_cx,
            layout_cx,
            traits: TextInputTraits::default(),
            updates: UpdateSink::none(),
            brush: PhantomData,
        }
    }

    /// Set the properties reported by [`TextInputClient::traits`].
    pub fn with_traits(mut self, traits: TextInputTraits) -> Self {
        self.traits = traits;
        self
    }

    pub fn traits_mut(&mut self) -> &mut TextInputTraits {
        &mut self.traits
    }

    pub fn editor(&self) -> &PlainEditor<T> {
        self.editor.borrow()
    }

    pub fn editor_mut(&mut self) -> &mut PlainEditor<T> {
        self.editor.borrow_mut()
    }

    /// A driver for the editor, for edits that do not go through [`TextInputClient`].
    pub fn driver(&mut self) -> PlainEditorDriver<'_, T> {
        self.editor.borrow_mut().driver(self.font_cx.borrow_mut(), self.layout_cx.borrow_mut())
    }

    /// Where the client reports its changes, typically the window's
    /// `send_ime_update`. Until this is set they go nowhere.
    pub fn with_update_sink(mut self, sink: UpdateSink) -> Self {
        self.updates = sink;
        self
    }

    /// See [`with_update_sink`](Self::with_update_sink).
    pub fn set_update_sink(&mut self, sink: UpdateSink) {
        self.updates = sink;
    }

    /// Report a change made other than through [`TextInputClient`]: to the editor directly
    /// (through [`editor_mut`](Self::editor_mut) or [`driver`](Self::driver)), or to the traits.
    pub fn notify(&mut self, update: TextInputUpdate) {
        self.updates.send(update);
    }

    /// The editor with an up-to-date layout.
    fn laid_out(&mut self) -> &PlainEditor<T> {
        let editor = self.editor.borrow_mut();
        editor.refresh_layout(self.font_cx.borrow_mut(), self.layout_cx.borrow_mut());
        editor
    }
}

/// A cursor at a byte index with the affinity `PlainEditor` itself uses.
fn cursor_at<T: Brush>(editor: &PlainEditor<T>, index: usize) -> Option<Cursor> {
    let affinity =
        if index >= editor.raw_text().len() { Affinity::Upstream } else { Affinity::Downstream };
    Some(Cursor::from_byte_index(editor.try_layout()?, index, affinity))
}

fn to_rect(bbox: parley::BoundingBox) -> Rect {
    Rect::new(bbox.x0, bbox.y0, bbox.x1, bbox.y1)
}

impl<T, E, F, L> TextInputClient for PlainEditorClient<T, E, F, L>
where
    T: Brush,
    E: BorrowMut<PlainEditor<T>>,
    F: BorrowMut<FontContext>,
    L: BorrowMut<LayoutContext<T>>,
{
    fn len(&self) -> usize {
        self.editor().raw_text().len()
    }

    fn text(&self, range: Range<usize>) -> Cow<'_, str> {
        let text = self.editor().raw_text();
        Cow::Borrowed(&text[clamp_range(text, range)])
    }

    fn selection(&self) -> Selection {
        let selection = self.editor().raw_selection();
        Selection::new(selection.anchor().index(), selection.focus().index())
    }

    fn set_selection(&mut self, selection: Selection) {
        let text = self.editor().raw_text();
        let anchor = floor_char_boundary(text, selection.anchor);
        let focus = floor_char_boundary(text, selection.focus);
        if Selection::new(anchor, focus) == self.selection() {
            return;
        }
        self.driver().select_byte_range(anchor, focus);
        self.updates.send(TextInputUpdate::SelectionChanged);
    }

    fn composition(&self) -> Option<Range<usize>> {
        self.editor().raw_compose().clone()
    }

    fn set_composition(&mut self, range: Option<Range<usize>>) {
        let range = range
            .map(|range| clamp_range(self.editor().raw_text(), range))
            .filter(|range| !range.is_empty());
        if range == *self.editor().raw_compose() {
            return;
        }
        match range {
            Some(range) => self.driver().set_compose_byte_range(range.start, range.end),
            None => self.driver().finish_compose(),
        }
    }

    fn replace(&mut self, range: Range<usize>, text: &str) {
        let range = clamp_range(self.editor().raw_text(), range);
        if range.is_empty() && text.is_empty() {
            return;
        }
        let selection = self.selection();
        let composition = self.composition();

        // `PlainEditor` can only replace its selection, so move the selection to the range,
        // replace, then put the selection and composition where the trait says they go. The
        // composition is dropped for the duration: `PlainEditor` adjusts it by its own rules,
        // which can leave it inside a character when the replacement overlaps it.
        let mut driver = self.driver();
        driver.finish_compose();
        driver.select_byte_range(range.start, range.end);
        driver.insert_or_replace_selection(text);
        driver.select_byte_range(
            adjust_offset(selection.anchor, &range, text.len()),
            adjust_offset(selection.focus, &range, text.len()),
        );
        let composition = composition
            .map(|composition| adjust_range(&composition, &range, text.len()))
            .filter(|composition| !composition.is_empty());
        if let Some(composition) = composition {
            driver.set_compose_byte_range(composition.start, composition.end);
        }
        self.updates.send(TextInputUpdate::TextChanged { range, new_len: text.len() });
    }

    fn rects_for_range(&mut self, range: Range<usize>, sink: &mut dyn FnMut(RangeRect)) {
        let editor = self.laid_out();
        let range = clamp_range(editor.raw_text(), range);
        let (Some(layout), Some(start), Some(end)) =
            (editor.try_layout(), cursor_at(editor, range.start), cursor_at(editor, range.end))
        else {
            return;
        };
        // Parley does not report the direction of each rectangle, only of the paragraph.
        let rtl = layout.is_rtl();
        if range.is_empty() {
            sink(RangeRect { rect: to_rect(start.geometry(layout, 0.0)), range, rtl });
            return;
        }
        ParleySelection::new(start, end).geometry_with(layout, |bbox, line| {
            let line = layout.get(line).map_or(range.clone(), |l| l.text_range());
            sink(RangeRect {
                rect: to_rect(bbox),
                range: range.start.max(line.start)..range.end.min(line.end),
                rtl,
            });
        });
    }

    fn bounds(&mut self) -> Option<Rect> {
        let layout = self.laid_out().try_layout()?;
        Some(Rect::new(0.0, 0.0, layout.full_width() as f64, layout.height() as f64))
    }

    fn hit_test(&mut self, point: Point) -> Option<usize> {
        let layout = self.laid_out().try_layout()?;
        Some(Cursor::from_point(layout, point.x as f32, point.y as f32).index())
    }

    fn offset_for_movement(&mut self, from: usize, movement: Movement) -> Option<usize> {
        let editor = self.laid_out();
        let len = editor.raw_text().len();
        let from = floor_char_boundary(editor.raw_text(), from);
        let layout = editor.try_layout()?;
        let cursor = cursor_at(editor, from)?;
        let selection = ParleySelection::from(cursor);
        // Parley moves by cluster visually; in a right-to-left paragraph "backward" is right.
        let rtl = layout.is_rtl();
        let moved = match movement {
            Movement::Left => selection.previous_visual(layout, false),
            Movement::Right => selection.next_visual(layout, false),
            Movement::Backward if rtl => selection.next_visual(layout, false),
            Movement::Backward => selection.previous_visual(layout, false),
            Movement::Forward if rtl => selection.previous_visual(layout, false),
            Movement::Forward => selection.next_visual(layout, false),
            Movement::Up => selection.previous_line(layout, false),
            Movement::Down => selection.next_line(layout, false),
            Movement::WordLeft => selection.previous_visual_word(layout, false),
            Movement::WordRight => selection.next_visual_word(layout, false),
            Movement::WordBackward => return Some(cursor.previous_logical_word(layout).index()),
            Movement::WordForward => return Some(cursor.next_logical_word(layout).index()),
            Movement::LineStart => selection.line_start(layout, false),
            Movement::LineEnd => selection.line_end(layout, false),
            Movement::ParagraphStart => selection.hard_line_start(layout, false),
            Movement::ParagraphEnd => selection.hard_line_end(layout, false),
            Movement::DocumentStart => return Some(0),
            Movement::DocumentEnd => return Some(len),
            _ => return None,
        };
        Some(moved.focus().index())
    }

    fn perform_action(&mut self, action: TextAction) -> bool {
        let (old_len, old_selection) = (self.len(), self.selection());
        let sink = std::mem::take(&mut self.updates);
        let handled = self.perform_unrecorded(action);
        // Describe what the action did as one change, whichever way it was carried out.
        self.updates = sink;
        let (new_len, selection) = (self.len(), self.selection());
        if new_len != old_len {
            let selected = old_selection.range();
            let update = match (new_len + selected.len()).checked_sub(old_len) {
                // The selection was replaced by what was inserted.
                Some(inserted) if !selected.is_empty() || new_len > old_len => {
                    TextInputUpdate::TextChanged { range: selected, new_len: inserted }
                },
                // Text next to the caret was deleted, which left the caret where it started.
                _ => {
                    let start = selection.start().min(selected.start);
                    let range = start..start + (old_len - new_len);
                    TextInputUpdate::TextChanged { range, new_len: 0 }
                },
            };
            self.updates.send(update);
        } else if selection != old_selection {
            self.updates.send(TextInputUpdate::SelectionChanged);
        }
        handled
    }

    fn traits(&self) -> TextInputTraits {
        self.traits.clone()
    }
}

impl<T, E, F, L> PlainEditorClient<T, E, F, L>
where
    T: Brush,
    E: BorrowMut<PlainEditor<T>>,
    F: BorrowMut<FontContext>,
    L: BorrowMut<LayoutContext<T>>,
{
    fn perform_unrecorded(&mut self, action: TextAction) -> bool {
        let rtl = self.laid_out().try_layout().is_some_and(|l| l.is_rtl());
        let read_only = self.traits.read_only;
        let multiline = self.traits.multiline;
        let mut driver = self.driver();
        match action {
            TextAction::Move(movement) => match movement {
                Movement::Left => driver.move_left(),
                Movement::Right => driver.move_right(),
                Movement::Backward if rtl => driver.move_right(),
                Movement::Backward => driver.move_left(),
                Movement::Forward if rtl => driver.move_left(),
                Movement::Forward => driver.move_right(),
                Movement::Up => driver.move_up(),
                Movement::Down => driver.move_down(),
                Movement::WordLeft => driver.move_word_left(),
                Movement::WordRight => driver.move_word_right(),
                Movement::WordBackward if rtl => driver.move_word_right(),
                Movement::WordBackward => driver.move_word_left(),
                Movement::WordForward if rtl => driver.move_word_left(),
                Movement::WordForward => driver.move_word_right(),
                Movement::LineStart => driver.move_to_line_start(),
                Movement::LineEnd => driver.move_to_line_end(),
                Movement::ParagraphStart => driver.move_to_hard_line_start(),
                Movement::ParagraphEnd => driver.move_to_hard_line_end(),
                Movement::DocumentStart => driver.move_to_text_start(),
                Movement::DocumentEnd => driver.move_to_text_end(),
                _ => return false,
            },
            TextAction::Extend(movement) => match movement {
                Movement::Left => driver.select_left(),
                Movement::Right => driver.select_right(),
                Movement::Backward if rtl => driver.select_right(),
                Movement::Backward => driver.select_left(),
                Movement::Forward if rtl => driver.select_left(),
                Movement::Forward => driver.select_right(),
                Movement::Up => driver.select_up(),
                Movement::Down => driver.select_down(),
                Movement::WordLeft => driver.select_word_left(),
                Movement::WordRight => driver.select_word_right(),
                Movement::WordBackward if rtl => driver.select_word_right(),
                Movement::WordBackward => driver.select_word_left(),
                Movement::WordForward if rtl => driver.select_word_left(),
                Movement::WordForward => driver.select_word_right(),
                Movement::LineStart => driver.select_to_line_start(),
                Movement::LineEnd => driver.select_to_line_end(),
                Movement::ParagraphStart => driver.select_to_hard_line_start(),
                Movement::ParagraphEnd => driver.select_to_hard_line_end(),
                Movement::DocumentStart => driver.select_to_text_start(),
                Movement::DocumentEnd => driver.select_to_text_end(),
                _ => return false,
            },
            TextAction::Delete(_) if read_only => return false,
            TextAction::Delete(movement) => match movement {
                Movement::Backward => driver.backdelete(),
                Movement::Forward => driver.delete(),
                Movement::WordBackward => driver.backdelete_word(),
                Movement::WordForward => driver.delete_word(),
                _ => {
                    let selection = self.selection();
                    let mut range = selection.range();
                    if range.is_empty() {
                        let Some(to) = self.offset_for_movement(selection.focus, movement) else {
                            return false;
                        };
                        range = range.start.min(to)..range.start.max(to);
                    }
                    self.replace(range.clone(), "");
                    self.set_selection(Selection::caret(range.start));
                },
            },
            TextAction::InsertLineBreak if multiline && !read_only => {
                driver.insert_or_replace_selection("\n");
            },
            TextAction::SelectAll => driver.select_all(),
            // The clipboard, undo history and focus traversal belong to the toolkit.
            _ => return false,
        }
        true
    }
}
