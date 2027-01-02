//! [`TextInputClient`] for Parley's [`PlainEditor`].
//!
//! [`PlainEditorClient`] bundles an editor with the font and layout contexts it needs to
//! re-layout after an edit. Each of the three can be owned or borrowed:
//!
//! - an application with one text field stores a `PlainEditorClient<T>` that owns all three;
//! - a toolkit that shares its contexts between widgets builds a short-lived `PlainEditorClient<T,
//!   &mut PlainEditor<T>, &mut FontContext, &mut LayoutContext<T>>` whenever the windowing layer
//!   asks for the document.
//!
//! Geometry is reported in the editor's layout space. Wrap the client in
//! [`text_input_client::WindowSpace`] to place it in a window.

#![cfg_attr(test, allow(clippy::disallowed_macros))]

use std::borrow::{BorrowMut, Cow};
use std::marker::PhantomData;
use std::ops::Range;

use parley::{
    Brush, Cluster, Cursor, FontContext, LayoutContext, PlainEditor, PlainEditorDriver,
    Selection as ParleySelection,
};
use text_input_client::{
    Affinity, Caret, Movement, Point, RangeRect, Rect, Selection, TextAction, TextChange,
    TextInputClient, TextInputTraits, TextInputUpdate, UpdateSink, adjust_offset, adjust_range,
    clamp_range, floor_char_boundary,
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
    /// `text_input_changed`. Until this is set they go nowhere.
    pub fn with_update_sink(mut self, sink: UpdateSink) -> Self {
        self.updates = sink;
        self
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

/// The Parley cursor for a caret.
fn to_cursor<T: Brush>(editor: &PlainEditor<T>, caret: Caret) -> Option<Cursor> {
    let affinity = match caret.affinity {
        // There is no text after the end for the caret to belong to.
        _ if caret.offset >= editor.raw_text().len() => parley::Affinity::Upstream,
        Affinity::Upstream => parley::Affinity::Upstream,
        Affinity::Downstream => parley::Affinity::Downstream,
    };
    Some(Cursor::from_byte_index(editor.try_layout()?, caret.offset, affinity))
}

/// The caret for a Parley cursor.
///
/// Parley's cursors also record an affinity where it makes no difference, which depends on how
/// they got there. That is left out, so that carets in the same place are equal.
fn to_caret<T: Brush>(editor: &PlainEditor<T>, cursor: Cursor) -> Caret {
    let downstream = Caret::from(cursor.index());
    if cursor.affinity() == parley::Affinity::Downstream {
        return downstream;
    }
    match (editor.try_layout(), to_cursor(editor, downstream)) {
        (Some(layout), Some(other))
            if cursor.geometry(layout, 0.0) != other.geometry(layout, 0.0) =>
        {
            Caret::new(cursor.index(), Affinity::Upstream)
        },
        _ => downstream,
    }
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
        Selection::to_caret(selection.anchor().index(), to_caret(self.editor(), selection.focus()))
    }

    fn set_selection(&mut self, selection: Selection) {
        let old = self.selection();
        self.select(selection);
        if self.selection() != old {
            self.updates.send(TextInputUpdate::SelectionChanged);
        }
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
        self.updates.send(TextInputUpdate::CompositionChanged);
    }

    fn replace(&mut self, range: Range<usize>, text: &str) -> bool {
        if self.traits.read_only {
            return false;
        }
        let range = clamp_range(self.editor().raw_text(), range);
        if range.is_empty() && text.is_empty() {
            return true;
        }
        let change = TextChange::new(range.start, &self.text(range.clone()), text);
        let selection = self.selection();
        let composition = self.composition();

        // The driver's edits replace its selection, which snaps to grapheme clusters. Replacing all
        // of the text is exact, and it is laid out again either way. The selection and the
        // composition are then put where the trait says they go.
        let mut new_text = self.editor().raw_text().to_owned();
        new_text.replace_range(range.clone(), text);
        let mut driver = self.driver();
        driver.finish_compose();
        driver.editor.set_text(&new_text);
        let composition = composition
            .map(|composition| adjust_range(&composition, &range, text.len()))
            .filter(|composition| !composition.is_empty());
        if let Some(composition) = composition {
            driver.set_compose_byte_range(composition.start, composition.end);
        }
        let caret =
            Caret::new(adjust_offset(selection.focus, &range, text.len()), selection.affinity);
        let anchor = adjust_offset(selection.anchor, &range, text.len());
        self.select(Selection::to_caret(anchor, caret));
        self.updates.send(TextInputUpdate::TextChanged(change));
        true
    }

    fn set_update_sink(&mut self, sink: UpdateSink) {
        self.updates = sink;
    }

    fn rects_for_range(&mut self, range: Range<usize>, sink: &mut dyn FnMut(RangeRect)) {
        let editor = self.laid_out();
        let range = clamp_range(editor.raw_text(), range);
        let (Some(layout), Some(start), Some(end)) = (
            editor.try_layout(),
            to_cursor(editor, range.start.into()),
            to_cursor(editor, range.end.into()),
        ) else {
            return;
        };
        if range.is_empty() {
            let rtl = Cluster::from_byte_index(layout, range.start)
                .map_or(layout.is_rtl(), |cluster| cluster.is_rtl());
            sink(RangeRect::new(to_rect(start.geometry(layout, 0.0)), range, rtl));
            return;
        }
        // This is `parley::Selection::geometry_with`, but split by direction, and with the text
        // that each rectangle is for.
        let selected = start.index()..end.index();
        for line in layout.lines() {
            let line_text = line.text_range();
            if line_text.end <= selected.start || selected.end <= line_text.start {
                continue;
            }
            let metrics = line.metrics();
            let y0 = metrics.block_min_coord.min(metrics.content_block_min_coord) as f64;
            let y1 = metrics.block_max_coord.max(metrics.content_block_max_coord) as f64;
            let mut x = metrics.offset as f64 + metrics.inline_min_coord as f64;
            let mut rects: Vec<RangeRect> = Vec::new();
            let mut newline_width = 0.0;
            for cluster in line.runs().flat_map(|run| run.visual_clusters()) {
                let (x0, text, rtl) = (x, cluster.text_range(), cluster.is_rtl());
                x += cluster.advance() as f64;
                if !selected.contains(&text.start) {
                    continue;
                }
                if cluster.is_hard_line_break() {
                    let font = cluster.run().font_metrics();
                    newline_width = (font.ascent + font.descent) as f64 * 0.25;
                }
                match rects.last_mut() {
                    Some(last)
                        if last.rtl == rtl
                            && last.rect.x1 == x0
                            && (last.range.end == text.start || last.range.start == text.end) =>
                    {
                        last.rect.x1 = x;
                        last.range = last.range.start.min(text.start)..last.range.end.max(text.end);
                    },
                    _ => rects.push(RangeRect::new(Rect::new(x0, y0, x, y1), text, rtl)),
                }
            }
            // A selected line break shows as some space at the end of the line.
            if let Some(last) = rects.last_mut() {
                last.rect.x1 += newline_width;
            }
            for mut rect in rects {
                rect.range = rect.range.start.max(range.start)..rect.range.end.min(range.end);
                sink(rect);
            }
        }
    }

    fn caret_rect(&mut self, caret: Caret) -> Option<Rect> {
        let editor = self.laid_out();
        let offset = floor_char_boundary(editor.raw_text(), caret.offset);
        let cursor = to_cursor(editor, Caret::new(offset, caret.affinity))?;
        Some(to_rect(cursor.geometry(editor.try_layout()?, 0.0)))
    }

    fn bounds(&mut self) -> Option<Rect> {
        let layout = self.laid_out().try_layout()?;
        Some(Rect::new(0.0, 0.0, layout.full_width() as f64, layout.height() as f64))
    }

    fn hit_test(&mut self, point: Point) -> Option<Caret> {
        let editor = self.laid_out();
        let cursor = Cursor::from_point(editor.try_layout()?, point.x as f32, point.y as f32);
        Some(to_caret(editor, cursor))
    }

    fn offset_for_movement(&mut self, from: Caret, movement: Movement) -> Option<Caret> {
        let editor = self.laid_out();
        let len = editor.raw_text().len();
        let offset = floor_char_boundary(editor.raw_text(), from.offset);
        let layout = editor.try_layout()?;
        let cursor = to_cursor(editor, Caret::new(offset, from.affinity))?;
        let selection = ParleySelection::from(cursor);
        let moved = match movement {
            Movement::Left => selection.previous_visual(layout, false),
            Movement::Right => selection.next_visual(layout, false),
            Movement::Backward => {
                let [before, _] = cursor.logical_clusters(layout);
                return Some(before.map_or(0, |cluster| cluster.text_range().start).into());
            },
            Movement::Forward => {
                let [_, after] = cursor.logical_clusters(layout);
                return Some(after.map_or(len, |cluster| cluster.text_range().end).into());
            },
            Movement::Up => selection.previous_line(layout, false),
            Movement::Down => selection.next_line(layout, false),
            Movement::WordLeft => selection.previous_visual_word(layout, false),
            Movement::WordRight => selection.next_visual_word(layout, false),
            Movement::WordBackward => {
                return Some(to_caret(editor, cursor.previous_logical_word(layout)));
            },
            Movement::WordForward => {
                return Some(to_caret(editor, cursor.next_logical_word(layout)));
            },
            Movement::LineStart => selection.line_start(layout, false),
            Movement::LineEnd => selection.line_end(layout, false),
            Movement::ParagraphStart => selection.hard_line_start(layout, false),
            Movement::ParagraphEnd => selection.hard_line_end(layout, false),
            Movement::DocumentStart => return Some(Caret::from(0)),
            Movement::DocumentEnd => return Some(Caret::from(len)),
            _ => return None,
        };
        Some(to_caret(editor, moved.focus()))
    }

    fn perform_action(&mut self, action: TextAction) -> bool {
        let (old, old_selection) = (self.editor().raw_text().to_owned(), self.selection());
        let sink = std::mem::take(&mut self.updates);
        let handled = self.perform_unrecorded(action);
        // Describe what the action did as one change, whichever way it was carried out.
        self.updates = sink;
        if let Some(change) = difference(&old, self.editor().raw_text()) {
            self.updates.send(TextInputUpdate::TextChanged(change));
        } else if self.selection() != old_selection {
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
    /// Set the selection without reporting it.
    fn select(&mut self, selection: Selection) {
        let editor = self.laid_out();
        let caret = |offset, affinity| {
            to_cursor(editor, Caret::new(floor_char_boundary(editor.raw_text(), offset), affinity))
        };
        if let (Some(anchor), Some(focus)) = (
            caret(selection.anchor, Affinity::Downstream),
            caret(selection.focus, selection.affinity),
        ) {
            self.driver().set_selection(ParleySelection::new(anchor, focus));
        }
    }

    fn perform_unrecorded(&mut self, action: TextAction) -> bool {
        // The driver only moves visually.
        if let TextAction::Move(movement) | TextAction::Extend(movement) = action
            && let Movement::Backward
            | Movement::Forward
            | Movement::WordBackward
            | Movement::WordForward = movement
        {
            let selection = self.selection();
            let extend = matches!(action, TextAction::Extend(_));
            let caret = match movement {
                Movement::Backward if !extend && !selection.is_collapsed() => {
                    selection.start().into()
                },
                Movement::Forward if !extend && !selection.is_collapsed() => selection.end().into(),
                _ => match self.offset_for_movement(selection.focus_caret(), movement) {
                    Some(caret) => caret,
                    None => return false,
                },
            };
            let anchor = if extend { selection.anchor } else { caret.offset };
            self.select(Selection::to_caret(anchor, caret));
            return true;
        }
        let read_only = self.traits.read_only;
        let multiline = self.traits.multiline;
        let mut driver = self.driver();
        match action {
            TextAction::Move(movement) => match movement {
                Movement::Left => driver.move_left(),
                Movement::Right => driver.move_right(),
                Movement::Up => driver.move_up(),
                Movement::Down => driver.move_down(),
                Movement::WordLeft => driver.move_word_left(),
                Movement::WordRight => driver.move_word_right(),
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
                Movement::Up => driver.select_up(),
                Movement::Down => driver.select_down(),
                Movement::WordLeft => driver.select_word_left(),
                Movement::WordRight => driver.select_word_right(),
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
                        let Some(to) = self.offset_for_movement(selection.focus_caret(), movement)
                        else {
                            return false;
                        };
                        range = range.start.min(to.offset)..range.start.max(to.offset);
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

/// The one change that turns `old` into `new`.
fn difference(old: &str, new: &str) -> Option<TextChange> {
    if old == new {
        return None;
    }
    let common = |a: &mut dyn Iterator<Item = char>, b: &mut dyn Iterator<Item = char>| -> usize {
        a.zip(b).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum()
    };
    let start = common(&mut old.chars(), &mut new.chars());
    let (old, new) = (&old[start..], &new[start..]);
    let end = common(&mut old.chars().rev(), &mut new.chars().rev());
    Some(TextChange::new(start, &old[..old.len() - end], &new[..new.len() - end]))
}
