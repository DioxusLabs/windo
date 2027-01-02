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
    fn replace(&mut self, range: Range<usize>, text: &str) -> bool {
        self.doc.replace(range, text)
    }
    fn rects_for_range(&mut self, range: Range<usize>, sink: &mut dyn FnMut(RangeRect)) {
        self.doc.rects_for_range(range, sink);
    }
    fn hit_test(&mut self, point: Point) -> Option<Caret> {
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
    assert_eq!(c.offset_for_movement(0.into(), Movement::Forward), None);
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
    assert_eq!(w.hit_test(Point::new(141.0, 100.0)), Some(Caret::from(6)));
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
        TextInputUpdate::TextChanged(TextChange::new(3, "本", "é")),
        TextInputUpdate::SelectionChanged,
        TextInputUpdate::SelectionChanged,
    ]);
    assert!(updates(&record).is_empty());

    // Composing is reported like any other edit; a platform adapter recognises what it caused.
    doc.set_composing_text("ni", None);
    assert_eq!(updates(&record)[0], TextInputUpdate::TextChanged(TextChange::new(3, "", "ni")));

    // So is the end of a composition.
    doc.finish_composition();
    doc.finish_composition();
    assert_eq!(updates(&record), [TextInputUpdate::CompositionChanged]);
}

/// A document that reports to a `PendingUpdates`.
fn tracked(text: &str) -> (SimpleDocument, Arc<Mutex<PendingUpdates>>) {
    let pending = Arc::new(Mutex::new(PendingUpdates::new()));
    let mut doc = SimpleDocument::new(text);
    doc.set_update_sink(UpdateSink::new({
        let pending = pending.clone();
        move |update| pending.lock().unwrap().push(update)
    }));
    (doc, pending)
}

#[test]
fn pending_updates_merge() {
    let mut pending = PendingUpdates::new();
    assert!(pending.is_empty());
    for _ in 0..1000 {
        pending.push(TextInputUpdate::LayoutChanged);
    }
    pending.push(TextInputUpdate::SelectionChanged);
    let taken = pending.take();
    assert!(taken.layout && taken.selection && !taken.reset);
    assert!(pending.is_empty());

    // A reset says everything that came before it, but not what comes after.
    pending.push(TextInputUpdate::SelectionChanged);
    pending.push(TextInputUpdate::Reset);
    pending.push(TextInputUpdate::LayoutChanged);
    assert!(pending.reset && pending.layout && !pending.selection);
    let mut earlier = PendingUpdates::new();
    earlier.push(TextInputUpdate::TraitsChanged);
    earlier.append(pending.clone());
    assert_eq!(earlier, pending);
}

#[test]
fn text_changes_merge_into_the_smallest_change_covering_them() {
    let edits: &[&[(Range<usize>, &str)]] = &[
        &[(3..3, "x"), (4..4, "y")],   // typing
        &[(3..6, ""), (1..3, "")],     // deleting backwards
        &[(0..1, "😀"), (8..12, "")],  // apart, in order
        &[(13..14, "zz"), (0..1, "")], // apart, out of order
        &[(1..6, "😀"), (3..4, "é")],  // the second inside the first
        &[(3..3, "日"), (0..13, "b")], // the first inside the second
        &[(0..14, ""), (0..0, "new"), (1..2, "")],
    ];
    for edits in edits {
        let old = "aé日😀bcde";
        let (mut doc, pending) = tracked(old);
        for (range, text) in *edits {
            doc.replace(range.clone(), text);
        }
        let change = pending.lock().unwrap().text.clone();
        let Some(TextChange::Replaced { range: changed, new_len, utf16_delta }) = change else {
            panic!("{edits:?}: {change:?}");
        };
        let new = doc.as_str();
        // What is outside the change is the same before and after.
        assert_eq!(old[..changed.start], new[..changed.start]);
        let new_end = changed.start + new_len;
        assert_eq!(old[changed.end..], new[new_end..], "{edits:?}");
        let utf16 = |text: &str| text.encode_utf16().count() as isize;
        assert_eq!(utf16_delta, utf16(new) - utf16(old), "{edits:?}");
    }

    let typed = TextChange::new(3, "", "x");
    assert_eq!(typed.then(&TextChange::new(4, "", "y")), TextChange::new(3, "", "xy"));
    assert_eq!(typed.then(&TextChange::Everything), TextChange::Everything);
    assert_eq!(TextChange::Everything.then(&typed), TextChange::Everything);
}

#[test]
fn own_edits_are_acknowledged() {
    let edits: &[fn(&mut SimpleDocument) -> Edit] = &[
        |doc| doc.set_composing_text("にほ", Some(0..3)),
        |doc| doc.compose_in(0..1, "x", None),
        |doc| doc.commit_text("日本"),
        |doc| doc.commit_in(2..2, "!"),
        |doc| doc.finish_composition(),
        |doc| doc.cancel_composition(),
        |doc| doc.delete_surrounding(1, 1),
        |doc| doc.delete_surrounding_utf16(1, 1),
        |doc| doc.edit(1..2, "", Selection::new(0, 1), None),
        |doc| doc.edit(100..200, "x", Selection::caret(7), None),
    ];
    for (index, edit) in edits.iter().enumerate() {
        let (mut doc, pending) = tracked("abcde");
        doc.set_selection(Selection::caret(3));
        if index > 1 {
            doc.set_composing_text("z", None);
        }
        pending.lock().unwrap().take();
        let edit = edit(&mut doc);
        let mut pending = pending.lock().unwrap();
        assert!(pending.acknowledge(&edit, &doc), "edit {index}");
        assert!(pending.is_empty(), "edit {index}: {pending:?}");
    }
}

#[test]
fn what_a_document_does_beyond_the_edit_is_kept() {
    let acknowledge = |pending: &Mutex<PendingUpdates>, edit: &Edit, doc: &SimpleDocument| {
        let mut pending = pending.lock().unwrap();
        (pending.acknowledge(edit, doc), pending.take())
    };

    // It reformats. The range and the length are the same, but not the text.
    let (mut doc, pending) = tracked("");
    let edit = doc.commit_text("ab");
    doc.replace(0..2, "AB");
    let (as_asked, left) = acknowledge(&pending, &edit, &doc);
    assert!(!as_asked);
    assert_eq!(left.text, Some(TextChange::new(0, "", "AB")));

    // It limits the length. What is left is relative to the document before the edit.
    let (mut doc, pending) = tracked("");
    let edit = doc.commit_text("abc");
    doc.replace(2..3, "");
    let (as_asked, left) = acknowledge(&pending, &edit, &doc);
    assert!(!as_asked);
    assert_eq!(left.text, Some(TextChange::new(0, "", "ab")));

    // It refuses the edit. There is nothing to report.
    let (mut doc, pending) = tracked("ab");
    doc.traits.read_only = true;
    let edit = doc.commit_text("abc");
    let (as_asked, left) = acknowledge(&pending, &edit, &doc);
    assert!(!as_asked && left.is_empty());

    // It claims to have made an edit that it didn't report.
    let (doc, pending) = tracked("abb");
    let edit = SimpleDocument::new("a").commit_text("b");
    let (as_asked, left) = acknowledge(&pending, &edit, &doc);
    assert!(!as_asked);
    assert_eq!(left.text, Some(TextChange::Everything));

    // It moves the field, or there is another document.
    let (mut doc, pending) = tracked("");
    let edit = doc.commit_text("abc");
    doc.notify(TextInputUpdate::LayoutChanged);
    let (as_asked, left) = acknowledge(&pending, &edit, &doc);
    assert!(as_asked && left.layout && left.text.is_none());
    doc.notify(TextInputUpdate::Reset);
    let (as_asked, left) = acknowledge(&pending, &edit, &doc);
    assert!(!as_asked && left.reset);
}

#[test]
fn reports_of_only_the_difference_are_acknowledged() {
    let edit = |old: &str, text: &str| {
        let mut doc = SimpleDocument::new(old);
        (doc.edit(1..3, text, Selection::caret(1 + text.len()), None), doc)
    };
    let acknowledged = |edit: &Edit, doc: &SimpleDocument, change: Option<TextChange>| {
        let mut pending = PendingUpdates::new();
        pending.text = change;
        pending.acknowledge(edit, doc) && pending.is_empty()
    };

    let (longer, doc) = edit("abcd", "bcx");
    assert!(acknowledged(&longer, &doc, Some(TextChange::new(3, "", "x"))));
    assert!(acknowledged(&longer, &doc, Some(TextChange::new(1, "bc", "bcx"))));
    // Something else changed too.
    assert!(!acknowledged(&longer, &doc, Some(TextChange::new(3, "d", "xd"))));
    assert!(!acknowledged(&longer, &doc, Some(TextChange::new(3, "", "xy"))));
    assert!(!acknowledged(&longer, &doc, Some(TextChange::Everything)));
    assert!(!acknowledged(&longer, &doc, None));

    let (same, doc) = edit("abcd", "bc");
    assert!(acknowledged(&same, &doc, None));
}

#[test]
fn a_refused_edit_moves_nothing() {
    let edits: &[fn(&mut SimpleDocument) -> Edit] = &[
        |doc| doc.set_composing_text("xyz", Some(0..1)),
        |doc| doc.commit_text("xyz"),
        |doc| doc.delete_surrounding(1, 1),
    ];
    for edit in edits {
        let mut doc = SimpleDocument::new("abcde");
        doc.set_selection(Selection::new(4, 2));
        doc.traits.read_only = true;
        assert!(!edit(&mut doc).accepted);
        assert_eq!(doc.as_str(), "abcde");
        assert_eq!(doc.selection(), Selection::new(4, 2));
        assert_eq!(doc.composition(), None);
        assert_eq!(doc.batch_depth(), 0);
    }

    // A composition that the input method ended does end.
    let mut doc = SimpleDocument::new("");
    doc.set_composing_text("ni", None);
    doc.traits.read_only = true;
    assert!(!doc.set_composing_text("nih", None).accepted);
    assert_eq!(doc.composition(), Some(0..2));
    assert!(!doc.commit_text("你").accepted);
    assert_eq!((doc.as_str(), doc.composition()), ("ni", None));
}

#[test]
fn targets_are_normalized_once() {
    // Inside "日".
    let (mut doc, pending) = tracked("日ab");
    pending.lock().unwrap().take();
    let edit = doc.compose_in(1..3, "x", None);
    assert_eq!((doc.as_str(), doc.composition()), ("xab", Some(0..1)));
    assert_eq!(doc.selection(), Selection::caret(1));
    assert!(pending.lock().unwrap().acknowledge(&edit, &doc));

    // Reversed, and a cursor inside a `char`.
    let (mut doc, pending) = tracked("abcd");
    #[allow(clippy::reversed_empty_ranges)]
    let edit = doc.compose_in(3..1, "日本", Some(4..100));
    assert_eq!((doc.as_str(), doc.composition()), ("a日本bcd", Some(1..7)));
    assert_eq!(doc.selection(), Selection::new(4, 7));
    assert!(pending.lock().unwrap().acknowledge(&edit, &doc));
}

#[test]
fn utf16_limits_do_not_include_half_a_surrogate_pair() {
    let mut doc = SimpleDocument::new("a😀😀b");
    doc.set_selection(Selection::caret(5));
    for (max, before, after) in [(0, "", ""), (1, "", ""), (2, "😀", "😀"), (3, "a😀", "😀b")]
    {
        assert_eq!(doc.text_before_selection_utf16(max), before);
        assert_eq!(doc.text_after_selection_utf16(max), after);
    }
    doc.delete_surrounding_utf16(1, 1);
    assert_eq!(doc.as_str(), "a😀😀b");
    doc.delete_surrounding_utf16(2, 3);
    assert_eq!(doc.as_str(), "a");
}

#[test]
fn wrong_reports_are_not_passed_on() {
    // The document deleted more than it was asked to and says it did not.
    let edit = SimpleDocument::new("abc").commit_in(1..2, "");
    let doc = SimpleDocument::new("c");
    let mut pending = PendingUpdates::new();
    pending.push(TextInputUpdate::TextChanged(TextChange::new(1, "b", "")));
    assert!(!pending.acknowledge(&edit, &doc));
    assert_eq!(pending.text, Some(TextChange::Everything));

    // An anchor that got that report notices too.
    let mut anchor = Utf16Anchor::new();
    anchor.to_utf16(&SimpleDocument::new("日本語"), 9);
    anchor.update(&TextInputUpdate::TextChanged(TextChange::new(3, "本", "")));
    assert_eq!(anchor.to_utf16(&SimpleDocument::new("abcdefgh"), 7), 7);
}

#[test]
fn generations_and_revisions() {
    let (mut doc, pending) = tracked("");
    let numbers = || {
        let pending = pending.lock().unwrap();
        (pending.generation(), pending.revision())
    };
    let first = numbers();
    doc.notify(TextInputUpdate::LayoutChanged);
    assert_eq!(numbers(), first);
    doc.commit_text("a");
    let second = numbers();
    assert!(second.0 == first.0 && second.1 != first.1);
    doc.notify(TextInputUpdate::Reset);
    let third = numbers();
    assert!(third.0 != second.0 && third.1 != second.1);

    // Taking the reports, and putting them back before later ones, does not go back.
    let mut taken = pending.lock().unwrap().take();
    assert_eq!(numbers(), third);
    assert!(pending.lock().unwrap().is_empty());
    doc.notify(TextInputUpdate::Reset);
    let fourth = numbers();
    taken.append(pending.lock().unwrap().take());
    assert_eq!((taken.generation(), taken.revision()), fourth);
    assert_ne!(fourth.0, third.0);
}

#[test]
fn a_stale_utf16_anchor_does_not_panic() {
    let mut anchor = Utf16Anchor::new();
    let long = SimpleDocument::new("a".repeat(100));
    for text in ["", "ab", &"日".repeat(40), &"😀".repeat(40)] {
        let doc = SimpleDocument::new(text);
        for offset in [0, 1, 50, 60, 99, usize::MAX] {
            anchor.to_utf16(&long, 100);
            anchor.to_utf16(&doc, offset);
            anchor.to_utf16(&long, 100);
            anchor.to_utf8(&doc, offset);
        }
        anchor.update(&TextInputUpdate::Reset);
        assert_eq!(anchor.to_utf16(&doc, usize::MAX), text.encode_utf16().count());
    }
}

#[test]
fn utf16_anchor() {
    let text = MIXED.repeat(200);
    let mut doc = Minimal::new(&text);
    let mut anchor = Utf16Anchor::new();
    let near = doc.utf8_to_utf16(1101);
    assert_eq!(anchor.to_utf16(&doc, 1101), near);

    // Near the last offset, little is read.
    doc.bytes_read.set(0);
    assert_eq!(anchor.to_utf8(&doc, near + 6), 1112);
    assert_eq!(anchor.to_utf16(&doc, 1101), near);
    assert!(doc.bytes_read.get() < 2000, "{}", doc.bytes_read.get());

    for offset in (0..=text.len()).rev().step_by(7) {
        let expected = doc.utf8_to_utf16(offset);
        assert_eq!(anchor.to_utf16(&doc, offset), expected, "{offset}");
    }
    for offset in (0..1200).step_by(7) {
        let expected = doc.utf16_to_utf8(offset);
        assert_eq!(anchor.to_utf8(&doc, offset), expected, "{offset}");
    }

    // It follows changes before, around and after it.
    for (range, text) in [(0..1, "😀日"), (1000..1101, "x"), (1900..1950, "")] {
        anchor.to_utf16(&doc, 1050);
        let range = clamp_range(doc.doc.as_str(), range);
        let removed = doc.text(range.clone()).into_owned();
        let change = TextChange::new(range.start, &removed, text);
        doc.replace(range, text);
        anchor.update(&TextInputUpdate::TextChanged(change));
        for offset in [1060, 0, doc.len()] {
            let mut anchor = anchor;
            let expected = doc.utf8_to_utf16(offset);
            assert_eq!(anchor.to_utf16(&doc, offset), expected);
        }
    }
}

#[test]
fn affinity_is_kept() {
    let mut doc = WindowSpace::new(SimpleDocument::new("abc"));
    let end_of_line = Caret::new(2, Affinity::Upstream);
    doc.set_selection(Selection::to_caret(0, end_of_line));
    assert_eq!(doc.selection().focus_caret(), end_of_line);
    assert_ne!(doc.selection(), Selection::new(0, 2));
    assert_eq!(Selection::from(end_of_line), Selection::caret(2).with_affinity(Affinity::Upstream));

    // An input method that sets the same offsets, or edits elsewhere, doesn't move the caret to the
    // other line.
    doc.set_selection_offsets(0, 2);
    assert_eq!(doc.selection().focus_caret(), end_of_line);
    doc.set_selection_offsets(2, 2);
    assert_eq!(doc.selection().focus_caret(), end_of_line);
    doc.commit_text("x");
    assert_eq!(doc.selection().affinity, Affinity::Upstream);
    doc.delete_surrounding(1, 0);
    assert_eq!(doc.selection().focus_caret(), end_of_line);
    doc.set_selection_offsets(1, 1);
    assert_eq!(doc.selection(), Selection::caret(1));
    // The application can.
    doc.set_selection(Selection::from(end_of_line));
    doc.set_selection(Selection::caret(2));
    assert_eq!(doc.selection(), Selection::caret(2));
}

#[test]
fn window_space_reports_its_own_and_inner_changes() {
    let (sink, record) = recorder();
    let mut field = WindowSpace::new(SimpleDocument::new("abc"));
    field.set_update_sink(sink);
    field.set_origin(Point::new(5.0, 5.0));
    field.set_origin(Point::new(5.0, 5.0));
    field.set_selection(Selection::caret(1));
    assert_eq!(updates(&record), [
        TextInputUpdate::LayoutChanged,
        TextInputUpdate::SelectionChanged
    ]);
}
