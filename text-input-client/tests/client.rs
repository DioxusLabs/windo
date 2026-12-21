use std::borrow::Cow;
use std::cell::Cell;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use text_input_client::*;

/// A client that implements only the required methods, to exercise the trait's defaults, and
/// records how much text was read from it.
struct Minimal {
    doc: SimpleDocument,
    bytes_read: Cell<usize>,
}

impl Minimal {
    fn new(text: &str) -> Self {
        Self { doc: SimpleDocument::new(text), bytes_read: Cell::new(0) }
    }
}

impl TextInputClient for Minimal {
    fn len(&self) -> usize {
        self.doc.len()
    }
    fn text(&self, range: Range<usize>) -> Cow<'_, str> {
        let text = self.doc.text(range);
        self.bytes_read.set(self.bytes_read.get() + text.len());
        text
    }
    fn selection(&self) -> Selection {
        self.doc.selection()
    }
    fn set_selection(&mut self, selection: Selection) {
        self.doc.set_selection(selection);
    }
    fn composition(&self) -> Option<Range<usize>> {
        self.doc.composition()
    }
    fn set_composition(&mut self, range: Option<Range<usize>>) {
        self.doc.set_composition(range);
    }
    fn replace(&mut self, range: Range<usize>, text: &str) {
        self.doc.replace(range, text);
    }
    fn rects_for_range(&mut self, range: Range<usize>, sink: &mut dyn FnMut(RangeRect)) {
        self.doc.rects_for_range(range, sink);
    }
    fn hit_test(&mut self, point: Point) -> Option<usize> {
        self.doc.hit_test(point)
    }
    fn perform_action(&mut self, action: TextAction) -> bool {
        self.doc.perform_action(action)
    }
}

// "a" 1/1, "é" 2/1, "日" 3/1, "😀" 4/2, "b" 1/1 (UTF-8 bytes / UTF-16 units).
const MIXED: &str = "aé日😀b";

#[test]
fn utf16_absolute_conversions() {
    let c = Minimal::new(MIXED);
    let pairs = [(0, 0), (1, 1), (3, 2), (6, 3), (10, 5), (11, 6)];
    for (utf8, utf16) in pairs {
        assert_eq!(c.utf8_to_utf16(utf8), utf16, "utf8 {utf8}");
        assert_eq!(c.utf16_to_utf8(utf16), utf8, "utf16 {utf16}");
    }
    // Inside the surrogate pair: rounds down to the start of the character.
    assert_eq!(c.utf16_to_utf8(4), 6);
    // Past the end: clamped.
    assert_eq!(c.utf16_to_utf8(100), 11);
    assert_eq!(c.utf8_to_utf16(100), 6);
}

#[test]
fn utf16_relative_conversions() {
    let c = Minimal::new(MIXED);
    assert_eq!(c.utf16_len(1..10), 4);
    assert_eq!(c.utf16_len(6..6), 0);
    assert_eq!(c.offset_by_utf16(6, 2), 10);
    assert_eq!(c.offset_by_utf16(6, 1), 6);
    assert_eq!(c.offset_by_utf16(10, -2), 6);
    assert_eq!(c.offset_by_utf16(10, -1), 6);
    assert_eq!(c.offset_by_utf16(10, -3), 3);
    assert_eq!(c.offset_by_utf16(3, -100), 0);
    assert_eq!(c.offset_by_utf16(3, 100), 11);
    assert_eq!(c.offset_by_utf16(3, 0), 3);
}

#[test]
fn utf16_conversions_cross_chunks() {
    // Long enough to span several scan chunks, with characters straddling chunk boundaries.
    let text = "x😀日é".repeat(500);
    let c = Minimal::new(&text);
    let mut utf16 = 0;
    for (utf8, ch) in text.char_indices() {
        if utf8 % 97 == 0 || ch == '😀' {
            assert_eq!(c.utf8_to_utf16(utf8), utf16);
            assert_eq!(c.utf16_to_utf8(utf16), utf8);
            assert_eq!(
                c.offset_by_utf16(text.len(), -((c.utf16_len(utf8..text.len())) as isize)),
                utf8
            );
        }
        utf16 += ch.len_utf16();
    }
}

#[test]
fn relative_queries_do_not_scan_the_document() {
    let text = "日本語".repeat(100_000);
    let mut c = Minimal::new(&text);
    let caret = text.len() / 2 + 3 - (text.len() / 2) % 3;
    c.set_selection(Selection::caret(caret));

    assert_eq!(c.text_before_selection_utf16(4), "日本語日");
    assert_eq!(c.text_after_selection_utf16(2), "本語");
    c.delete_surrounding_utf16(1, 1);
    assert_eq!(c.len(), text.len() - 6);
    assert_eq!(c.selection(), Selection::caret(caret - 3));
    assert!(
        c.bytes_read.get() < 4096,
        "read {} bytes of a {} byte document",
        c.bytes_read.get(),
        text.len()
    );
}

#[test]
fn default_rect_for_range_is_union_of_lines() {
    let mut c = Minimal::new("abc\ndefgh");
    assert_eq!(c.rect_for_range(1..7), Some(Rect::new(0.0, 0.0, 30.0, 40.0)));
    // An empty range is the caret.
    assert_eq!(c.rect_for_range(5..5), Some(Rect::new(10.0, 20.0, 10.0, 40.0)));
    let mut rects = Vec::new();
    c.rects_for_range(1..7, &mut |r| rects.push((r.rect, r.range)));
    assert_eq!(rects, [
        (Rect::new(10.0, 0.0, 30.0, 20.0), 1..3),
        (Rect::new(0.0, 20.0, 30.0, 40.0), 4..7),
    ]);
    assert_eq!(c.bounds(), None);
    assert_eq!(c.offset_for_movement(0, Movement::Forward), None);
    assert_eq!(c.traits(), TextInputTraits::default());
}

#[test]
fn out_of_range_and_mid_char_offsets_are_tolerated() {
    let mut d = SimpleDocument::new("日本");
    assert_eq!(d.text(1..100), "日本");
    assert_eq!(d.text(4..5), "");
    d.set_selection(Selection::new(4, 99));
    assert_eq!(d.selection(), Selection::new(3, 6));
    d.set_composition(Some(1..5));
    assert_eq!(d.composition(), Some(0..3));
    d.replace(4..100, "x");
    assert_eq!(d.as_str(), "日x");
}

#[test]
fn replace_adjusts_selection_and_composition() {
    let mut d = SimpleDocument::new("hello world");
    d.set_selection(Selection::new(6, 11));
    d.set_composition(Some(6..11));
    // Before both: shifted.
    d.replace(0..5, "hi");
    assert_eq!(d.as_str(), "hi world");
    assert_eq!(d.selection(), Selection::new(3, 8));
    assert_eq!(d.composition(), Some(3..8));
    // Replacing exactly the composition keeps it covering the new text.
    d.replace(3..8, "日本");
    assert_eq!(d.composition(), Some(3..9));
    assert_eq!(d.selection(), Selection::new(3, 9));
    // Deleting it ends the composition.
    d.replace(3..9, "");
    assert_eq!(d.composition(), None);
    assert_eq!(d.selection(), Selection::caret(3));
    // An insertion at the caret leaves the caret before the inserted text.
    d.replace(3..3, "x");
    assert_eq!(d.selection(), Selection::caret(3));
}

#[test]
fn composition_with_multi_byte_text() {
    let mut d = SimpleDocument::new("ab");
    d.set_selection(Selection::caret(1));

    d.set_composing_text("に", None);
    assert_eq!(d.as_str(), "aにb");
    assert_eq!(d.composition(), Some(1..4));
    assert_eq!(d.selection(), Selection::caret(4));

    // The composition is replaced, not appended to.
    d.set_composing_text("にほん", Some(3..6));
    assert_eq!(d.as_str(), "aにほんb");
    assert_eq!(d.composition(), Some(1..10));
    assert_eq!(d.selection(), Selection::new(4, 7));

    d.commit_text("日本");
    assert_eq!(d.as_str(), "a日本b");
    assert_eq!(d.composition(), None);
    assert_eq!(d.selection(), Selection::caret(7));
    assert_eq!(d.batch_depth(), 0);
}

#[test]
fn composition_cancel() {
    let mut d = SimpleDocument::new("ab");
    d.set_selection(Selection::caret(1));
    d.set_composing_text("ni", None);
    // An empty preedit removes the composition.
    d.set_composing_text("", None);
    assert_eq!(d.as_str(), "ab");
    assert_eq!(d.composition(), None);
    assert_eq!(d.selection(), Selection::caret(1));

    d.set_composing_text("你", None);
    d.cancel_composition();
    assert_eq!(d.as_str(), "ab");
    assert_eq!(d.composition(), None);
    assert_eq!(d.selection(), Selection::caret(1));

    d.set_composing_text("你", None);
    d.finish_composition();
    assert_eq!(d.as_str(), "a你b");
    assert_eq!(d.composition(), None);
    assert_eq!(d.selection(), Selection::caret(4));
}

#[test]
fn selection_is_replaced_by_commit_and_by_composition() {
    let mut d = SimpleDocument::new("héllo wörld");
    d.set_selection(Selection::new(13, 7)); // "wörld", backwards
    d.commit_text("世界");
    assert_eq!(d.as_str(), "héllo 世界");
    assert_eq!(d.selection(), Selection::caret(13));

    d.set_selection(Selection::new(0, 6)); // "héllo"
    d.set_composing_text("こん", None);
    assert_eq!(d.as_str(), "こん 世界");
    assert_eq!(d.composition(), Some(0..6));
    d.commit_text("今日は");
    assert_eq!(d.as_str(), "今日は 世界");
    assert_eq!(d.selection(), Selection::caret(9));
}

#[test]
fn delete_surrounding_across_non_ascii() {
    let mut d = SimpleDocument::new("aé日😀b");
    d.set_selection(Selection::caret(6)); // between 日 and 😀
    d.delete_surrounding(3, 4);
    assert_eq!(d.as_str(), "aéb");
    assert_eq!(d.selection(), Selection::caret(3));

    // Lengths that would split a character keep it.
    let mut d = SimpleDocument::new("aé日😀b");
    d.set_selection(Selection::caret(6));
    d.delete_surrounding(4, 5);
    assert_eq!(d.as_str(), "aé");
    let mut d = SimpleDocument::new("aé日😀b");
    d.set_selection(Selection::caret(6));
    d.delete_surrounding(2, 3);
    assert_eq!(d.as_str(), "aé日😀b");

    // Clamped to the document.
    let mut d = SimpleDocument::new("aé日😀b");
    d.set_selection(Selection::caret(6));
    d.delete_surrounding(100, 100);
    assert_eq!(d.as_str(), "");
    assert_eq!(d.selection(), Selection::caret(0));
}

#[test]
fn delete_surrounding_keeps_selection_and_composition() {
    // Selection: neither end is deleted.
    let mut d = SimpleDocument::new("日本語のテキスト");
    d.set_selection(Selection::new(6, 12)); // "語の"
    d.delete_surrounding(3, 3);
    assert_eq!(d.as_str(), "日語のキスト");
    assert_eq!(d.selection(), Selection::new(3, 9));

    // Composition: measured from outside the preedit, which survives.
    let mut d = SimpleDocument::new("日本テキスト");
    d.set_selection(Selection::caret(6));
    d.set_composing_text("ご", None);
    d.delete_surrounding(3, 3);
    assert_eq!(d.as_str(), "日ごキスト");
    assert_eq!(d.composition(), Some(3..6));
    assert_eq!(d.selection(), Selection::caret(6));

    // UTF-16 lengths, as Android counts them.
    let mut d = SimpleDocument::new("a😀|😀b");
    d.set_selection(Selection::caret(6));
    d.delete_surrounding_utf16(3, 2);
    assert_eq!(d.as_str(), "ab");
    assert_eq!(d.selection(), Selection::caret(1));
}

#[test]
fn window_space_transforms_geometry_only() {
    let mut w = WindowSpace::new(SimpleDocument::new("abc\ndef"));
    w.set_origin(Point::new(100.0, 50.0));
    w.set_scale(2.0);

    assert_eq!(w.rect_for_range(1..2), Some(Rect::new(120.0, 50.0, 140.0, 90.0)));
    let mut rects = Vec::new();
    w.rects_for_range(0..7, &mut |r| rects.push(r.rect));
    assert_eq!(rects, [Rect::new(100.0, 50.0, 160.0, 90.0), Rect::new(100.0, 90.0, 160.0, 130.0),]);
    assert_eq!(w.hit_test(Point::new(141.0, 100.0)), Some(6));
    assert_eq!(w.bounds(), Some(Rect::new(100.0, 50.0, 160.0, 130.0)));
    w.set_clip(Some(Rect::new(100.0, 50.0, 150.0, 70.0)));
    assert_eq!(w.bounds(), Some(Rect::new(100.0, 50.0, 150.0, 70.0)));

    // Document methods pass straight through.
    w.commit_text("!");
    assert_eq!(w.inner().as_str(), "abc\ndef!");
    assert_eq!(w.len(), 8);
    assert_eq!(w.selection(), Selection::caret(8));
}

#[test]
fn works_through_dyn_and_references() {
    let mut d = SimpleDocument::new("a");
    {
        let client: &mut dyn TextInputClient = &mut d;
        client.commit_text("😀");
        assert_eq!(client.utf8_to_utf16(client.len()), 3);
        let mut wrapped = WindowSpace::new(client);
        wrapped.set_composing_text("x", None);
    }
    assert_eq!(d.as_str(), "a😀x");
    assert_eq!(d.composition(), Some(5..6));
}

#[test]
fn simple_document_actions() {
    let mut d = SimpleDocument::new("foo bar\nbaz");
    d.traits.multiline = true;
    assert!(d.perform_action(TextAction::Move(Movement::DocumentStart)));
    assert!(d.perform_action(TextAction::Extend(Movement::WordForward)));
    assert_eq!(d.selection(), Selection::new(0, 3));
    assert!(d.perform_action(TextAction::Delete(Movement::Backward)));
    assert_eq!(d.as_str(), " bar\nbaz");
    assert!(d.perform_action(TextAction::Move(Movement::Down)));
    assert_eq!(d.selection(), Selection::caret(5));
    assert!(d.perform_action(TextAction::Move(Movement::LineEnd)));
    assert!(d.perform_action(TextAction::Delete(Movement::WordBackward)));
    assert_eq!(d.as_str(), " bar\n");
    assert!(d.perform_action(TextAction::InsertLineBreak));
    assert_eq!(d.as_str(), " bar\n\n");
    assert!(!d.perform_action(TextAction::Paste));
}

/// A sink that records what it is sent, and the record.
fn recorder() -> (UpdateSink, Arc<Mutex<Vec<TextInputUpdate>>>) {
    let record = Arc::new(Mutex::new(Vec::new()));
    let sink = UpdateSink::new({
        let record = record.clone();
        move |update| record.lock().unwrap().push(update)
    });
    (sink, record)
}

fn updates(record: &Mutex<Vec<TextInputUpdate>>) -> Vec<TextInputUpdate> {
    std::mem::take(&mut *record.lock().unwrap())
}

#[test]
fn changes_are_reported_in_order() {
    let mut doc = SimpleDocument::new("日本");
    // Without a sink, changes go nowhere.
    doc.set_selection(Selection::caret(3));
    let (sink, record) = recorder();
    doc.set_update_sink(sink);
    assert!(updates(&record).is_empty());

    doc.replace(3..6, "é");
    doc.set_selection(Selection::caret(0));
    // Setting the selection it already has is not a change.
    doc.set_selection(Selection::caret(0));
    doc.perform_action(TextAction::Move(Movement::Forward));
    assert_eq!(updates(&record), [
        TextInputUpdate::TextChanged { range: 3..6, new_len: 2 },
        TextInputUpdate::SelectionChanged,
        TextInputUpdate::SelectionChanged,
    ]);
    assert!(updates(&record).is_empty());

    // Composing is reported like any other edit; a platform adapter drops what it caused.
    doc.set_composing_text("ni", None);
    assert_eq!(updates(&record)[0], TextInputUpdate::TextChanged { range: 3..3, new_len: 2 });
}

#[test]
fn update_queue_stays_small() {
    let mut queue = UpdateQueue::new();
    for _ in 0..10 {
        queue.push(TextInputUpdate::LayoutChanged);
    }
    queue.push(TextInputUpdate::SelectionChanged);
    assert_eq!(queue.pop(), Some(TextInputUpdate::LayoutChanged));
    assert_eq!(queue.pop(), Some(TextInputUpdate::SelectionChanged));
    assert!(queue.is_empty());

    // A reset says everything that came before it.
    queue.push(TextInputUpdate::TextChanged { range: 0..1, new_len: 1 });
    queue.push(TextInputUpdate::Reset);
    assert_eq!(queue.pop(), Some(TextInputUpdate::Reset));
    assert!(queue.is_empty());

    for at in 0..2 * UpdateQueue::CAPACITY {
        queue.push(TextInputUpdate::TextChanged { range: at..at, new_len: 1 });
    }
    assert_eq!(queue.pop(), Some(TextInputUpdate::Reset));
}

#[test]
fn window_space_reports_its_own_and_inner_changes() {
    let (sink, record) = recorder();
    let mut document = SimpleDocument::new("abc");
    document.set_update_sink(sink.clone());
    let mut field = WindowSpace::new(document);
    field.set_update_sink(sink);
    field.set_origin(Point::new(5.0, 5.0));
    field.set_origin(Point::new(5.0, 5.0));
    field.set_selection(Selection::caret(1));
    assert_eq!(updates(&record), [
        TextInputUpdate::LayoutChanged,
        TextInputUpdate::SelectionChanged
    ]);
}
