use std::borrow::Cow;
use std::ops::Range;

use crate::{
    Movement, Point, RangeRect, Rect, Selection, TextAction, TextInputClient, TextInputTraits,
    TextInputUpdate, UpdateSink, adjust_offset, adjust_range, clamp_range, floor_char_boundary,
};

/// A minimal [`TextInputClient`] backed by a `String`.
///
/// It is a reference implementation of the trait's contract and a test double for platform
/// adapters. Its geometry is a fixed grid: every `char` occupies one cell and `'\n'` starts a
/// new row. It does not segment graphemes and its movements are logical.
#[derive(Clone, Debug)]
pub struct SimpleDocument {
    text: String,
    selection: Selection,
    composition: Option<Range<usize>>,
    /// The size of one `char` cell.
    pub cell: (f64, f64),
    pub traits: TextInputTraits,
    batch_depth: usize,
    updates: UpdateSink,
}

impl Default for SimpleDocument {
    fn default() -> Self {
        Self::new("")
    }
}

impl SimpleDocument {
    /// A document containing `text` with the caret at its end.
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let selection = Selection::caret(text.len());
        Self {
            text,
            selection,
            composition: None,
            cell: (10.0, 20.0),
            traits: TextInputTraits::default(),
            batch_depth: 0,
            updates: UpdateSink::none(),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Where the document reports its changes. Until this is set they go nowhere.
    pub fn set_update_sink(&mut self, sink: UpdateSink) {
        self.updates = sink;
    }

    /// Report a change that the document cannot see itself, such as to [`traits`](Self::traits)
    /// or [`cell`](Self::cell).
    pub fn notify(&mut self, update: TextInputUpdate) {
        self.updates.send(update);
    }

    fn set_selection_recorded(&mut self, selection: Selection) {
        if selection != self.selection {
            self.selection = selection;
            self.updates.send(TextInputUpdate::SelectionChanged);
        }
    }

    /// How many [`begin_batch`](TextInputClient::begin_batch) calls are currently open.
    pub fn batch_depth(&self) -> usize {
        self.batch_depth
    }

    /// The `(row, column)` of `offset`, counting `char`s.
    fn row_col(&self, offset: usize) -> (usize, usize) {
        let before = &self.text[..offset];
        let row = before.matches('\n').count();
        let row_start = before.rfind('\n').map_or(0, |i| i + 1);
        (row, before[row_start..].chars().count())
    }

    /// The byte range of the row containing `offset`, without its line break.
    fn row_range(&self, offset: usize) -> Range<usize> {
        let start = self.text[..offset].rfind('\n').map_or(0, |i| i + 1);
        let end = self.text[offset..].find('\n').map_or(self.text.len(), |i| offset + i);
        start..end
    }

    fn word_boundary(&self, from: usize, forward: bool) -> usize {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        if forward {
            let rest = &self.text[from..];
            let skip = rest.find(is_word).unwrap_or(rest.len());
            let rest = &rest[skip..];
            from + skip + rest.find(|c| !is_word(c)).unwrap_or(rest.len())
        } else {
            let before = self.text[..from].trim_end_matches(|c| !is_word(c));
            before
                .char_indices()
                .rev()
                .take_while(|(_, c)| is_word(*c))
                .last()
                .map_or(before.len(), |(i, _)| i)
        }
    }
}

impl TextInputClient for SimpleDocument {
    fn len(&self) -> usize {
        self.text.len()
    }

    fn text(&self, range: Range<usize>) -> Cow<'_, str> {
        Cow::Borrowed(&self.text[clamp_range(&self.text, range)])
    }

    fn selection(&self) -> Selection {
        self.selection
    }

    fn set_selection(&mut self, selection: Selection) {
        self.set_selection_recorded(Selection::new(
            floor_char_boundary(&self.text, selection.anchor),
            floor_char_boundary(&self.text, selection.focus),
        ));
    }

    fn composition(&self) -> Option<Range<usize>> {
        self.composition.clone()
    }

    fn set_composition(&mut self, range: Option<Range<usize>>) {
        self.composition =
            range.map(|range| clamp_range(&self.text, range)).filter(|range| !range.is_empty());
    }

    fn replace(&mut self, range: Range<usize>, text: &str) {
        let range = clamp_range(&self.text, range);
        if range.is_empty() && text.is_empty() {
            return;
        }
        self.text.replace_range(range.clone(), text);
        self.updates
            .send(TextInputUpdate::TextChanged { range: range.clone(), new_len: text.len() });
        self.selection = Selection::new(
            adjust_offset(self.selection.anchor, &range, text.len()),
            adjust_offset(self.selection.focus, &range, text.len()),
        );
        self.composition = self
            .composition
            .take()
            .map(|composition| adjust_range(&composition, &range, text.len()))
            .filter(|composition| !composition.is_empty());
    }

    fn begin_batch(&mut self) {
        self.batch_depth += 1;
    }

    fn end_batch(&mut self) {
        self.batch_depth = self.batch_depth.saturating_sub(1);
    }

    fn rects_for_range(&mut self, range: Range<usize>, sink: &mut dyn FnMut(RangeRect)) {
        let range = clamp_range(&self.text, range);
        let (w, h) = self.cell;
        let mut pos = range.start;
        loop {
            let row = self.row_range(pos);
            let end = range.end.min(row.end);
            let (row_index, col) = self.row_col(pos);
            let cols = self.text[pos..end].chars().count();
            sink(RangeRect {
                rect: Rect::new(
                    col as f64 * w,
                    row_index as f64 * h,
                    (col + cols) as f64 * w,
                    (row_index + 1) as f64 * h,
                ),
                range: pos..end,
                rtl: false,
            });
            if range.end <= row.end {
                break;
            }
            pos = row.end + 1;
        }
    }

    fn bounds(&mut self) -> Option<Rect> {
        let (w, h) = self.cell;
        let rows = self.text.split('\n').count();
        let cols = self.text.split('\n').map(|row| row.chars().count()).max().unwrap_or(0);
        Some(Rect::new(0.0, 0.0, cols as f64 * w, rows as f64 * h))
    }

    fn hit_test(&mut self, point: Point) -> Option<usize> {
        let (w, h) = self.cell;
        let row_count = self.text.split('\n').count();
        let row_index = ((point.y / h).floor().max(0.0) as usize).min(row_count - 1);
        let mut offset = 0;
        for (index, row) in self.text.split('\n').enumerate() {
            if index == row_index {
                let col = (point.x / w).round().max(0.0) as usize;
                return Some(
                    offset + row.char_indices().nth(col).map_or(row.len(), |(byte, _)| byte),
                );
            }
            offset += row.len() + 1;
        }
        None
    }

    fn offset_for_movement(&mut self, from: usize, movement: Movement) -> Option<usize> {
        let from = floor_char_boundary(&self.text, from);
        Some(match movement {
            Movement::Backward | Movement::Left => {
                self.text[..from].char_indices().next_back().map_or(0, |(i, _)| i)
            },
            Movement::Forward | Movement::Right => {
                self.text[from..].chars().next().map_or(from, |c| from + c.len_utf8())
            },
            Movement::WordBackward | Movement::WordLeft => self.word_boundary(from, false),
            Movement::WordForward | Movement::WordRight => self.word_boundary(from, true),
            Movement::LineStart | Movement::ParagraphStart => self.row_range(from).start,
            Movement::LineEnd | Movement::ParagraphEnd => self.row_range(from).end,
            Movement::DocumentStart => 0,
            Movement::DocumentEnd => self.text.len(),
            Movement::Up | Movement::Down => {
                let caret = self.rect_for_range(from..from)?;
                let dy = if movement == Movement::Up { -0.5 } else { 1.5 };
                let y = caret.y0 + dy * self.cell.1;
                if y < 0.0 || y > self.bounds()?.y1 {
                    return None;
                }
                self.hit_test(Point::new(caret.x0, y))?
            },
            _ => return None,
        })
    }

    fn perform_action(&mut self, action: TextAction) -> bool {
        match action {
            TextAction::Move(movement) => {
                let selection = self.selection;
                let offset = if !selection.is_collapsed()
                    && matches!(movement, Movement::Backward | Movement::Left)
                {
                    selection.start()
                } else if !selection.is_collapsed()
                    && matches!(movement, Movement::Forward | Movement::Right)
                {
                    selection.end()
                } else {
                    match self.offset_for_movement(selection.focus, movement) {
                        Some(offset) => offset,
                        None => return false,
                    }
                };
                self.set_selection_recorded(Selection::caret(offset));
                true
            },
            TextAction::Extend(movement) => {
                let Some(focus) = self.offset_for_movement(self.selection.focus, movement) else {
                    return false;
                };
                self.set_selection_recorded(Selection::new(self.selection.anchor, focus));
                true
            },
            TextAction::Delete(movement) => {
                if self.traits.read_only {
                    return false;
                }
                let mut range = self.selection.range();
                if range.is_empty() {
                    let Some(to) = self.offset_for_movement(range.start, movement) else {
                        return false;
                    };
                    range = range.start.min(to)..range.start.max(to);
                }
                self.replace(range.clone(), "");
                self.set_selection_recorded(Selection::caret(range.start));
                true
            },
            TextAction::InsertLineBreak if self.traits.multiline && !self.traits.read_only => {
                self.commit_text("\n");
                true
            },
            TextAction::SelectAll => {
                self.set_selection_recorded(Selection::new(0, self.text.len()));
                true
            },
            _ => false,
        }
    }

    fn traits(&self) -> TextInputTraits {
        self.traits.clone()
    }
}
