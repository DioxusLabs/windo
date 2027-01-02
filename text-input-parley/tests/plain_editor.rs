use std::sync::{Arc, Mutex};

use parley::{FontContext, LayoutContext, PlainEditor};
use text_input_client::{
    Affinity, Caret, Movement, Point, Selection, TextAction, TextChange, TextInputClient,
    TextInputClientExt, TextInputUpdate, UpdateSink, WindowSpace,
};
use text_input_parley::PlainEditorClient;

type Client = PlainEditorClient<()>;

fn client(text: &str) -> Client {
    let mut editor = PlainEditor::new(16.0);
    editor.set_text(text);
    let mut client = Client::new(editor, FontContext::new(), LayoutContext::new());
    client.traits_mut().multiline = true;
    client.set_selection(Selection::caret(text.len()));
    client
}

/// Whether text can be shaped at all: geometry assertions need at least one system font.
#[allow(clippy::disallowed_macros)]
fn has_fonts(c: &mut Client) -> bool {
    c.set_selection(Selection::caret(0));
    let before = c.len();
    let ok = c.rect_for_range(0..before).is_some_and(|rect| before == 0 || rect.width() > 0.0);
    if !ok {
        eprintln!("no usable fonts: skipping geometry assertions");
    }
    ok
}

#[test]
fn document_and_selection() {
    let mut c = client("héllo");
    assert_eq!(c.len(), 6);
    assert_eq!(c.text(1..3), "é");
    assert_eq!(c.text(3..100), "llo");
    assert_eq!(c.text(2..100), "éllo");
    assert_eq!(c.selection(), Selection::caret(6));
    c.set_selection(Selection::new(3, 1));
    assert_eq!(c.selection(), Selection::new(3, 1));
    // Mid-char and out-of-range offsets round down / clamp.
    c.set_selection(Selection::new(2, 99));
    assert_eq!(c.selection(), Selection::new(1, 6));
    assert_eq!(c.utf8_to_utf16(6), 5);
}

#[test]
fn replace_keeps_selection_and_composition() {
    let mut c = client("hello world");
    c.set_selection(Selection::new(6, 11));
    c.set_composition(Some(6..11));
    c.replace(0..5, "日本");
    assert_eq!(c.editor().raw_text(), "日本 world");
    assert_eq!(c.selection(), Selection::new(7, 12));
    assert_eq!(c.composition(), Some(7..12));

    // Replacing the composition keeps it covering the replacement.
    c.replace(7..12, "世界!");
    assert_eq!(c.editor().raw_text(), "日本 世界!");
    assert_eq!(c.composition(), Some(7..14));

    // Removing it ends the composition.
    c.replace(7..14, "");
    assert_eq!(c.composition(), None);
    assert_eq!(c.selection(), Selection::caret(7));
    assert!(!c.editor().is_composing());
}

#[test]
fn composition_replace_commit_and_cancel() {
    let mut c = client("ab");
    c.set_selection(Selection::caret(1));

    c.set_composing_text("に", None);
    assert_eq!(c.editor().raw_text(), "aにb");
    assert_eq!(c.composition(), Some(1..4));
    // `PlainEditor::text` hides the preedit; the client exposes the whole document.
    assert_eq!(c.editor().text().to_string(), "ab");
    assert_eq!(c.text(0..c.len()), "aにb");

    c.set_composing_text("にほん", Some(3..6));
    assert_eq!(c.editor().raw_text(), "aにほんb");
    assert_eq!(c.composition(), Some(1..10));
    assert_eq!(c.selection(), Selection::new(4, 7));

    c.commit_text("日本");
    assert_eq!(c.editor().raw_text(), "a日本b");
    assert_eq!(c.composition(), None);
    assert_eq!(c.selection(), Selection::caret(7));

    c.set_composing_text("ご", None);
    c.cancel_composition();
    assert_eq!(c.editor().raw_text(), "a日本b");
    assert_eq!(c.composition(), None);
    assert_eq!(c.selection(), Selection::caret(7));

    c.set_composing_text("ご", None);
    c.set_composing_text("", None);
    assert_eq!(c.editor().raw_text(), "a日本b");
    assert!(!c.editor().is_composing());
}

#[test]
fn commit_replaces_selection() {
    let mut c = client("héllo wörld");
    c.set_selection(Selection::new(13, 7));
    c.commit_text("世界");
    assert_eq!(c.editor().raw_text(), "héllo 世界");
    assert_eq!(c.selection(), Selection::caret(13));
}

#[test]
fn delete_surrounding_non_ascii() {
    let mut c = client("aé日😀b");
    c.set_selection(Selection::caret(6));
    c.delete_surrounding(3, 4);
    assert_eq!(c.editor().raw_text(), "aéb");
    assert_eq!(c.selection(), Selection::caret(3));

    // With a composition in progress the preedit survives and stays marked.
    let mut c = client("日本テキスト");
    c.set_selection(Selection::caret(6));
    c.set_composing_text("ご", None);
    c.delete_surrounding(3, 3);
    assert_eq!(c.editor().raw_text(), "日ごキスト");
    assert_eq!(c.composition(), Some(3..6));
    assert_eq!(c.selection(), Selection::caret(6));

    let mut c = client("a😀|😀b");
    c.set_selection(Selection::caret(6));
    c.delete_surrounding_utf16(3, 2);
    assert_eq!(c.editor().raw_text(), "ab");
}

#[test]
fn actions() {
    let mut c = client("foo bar\nbaz");
    assert!(c.perform_action(TextAction::Move(Movement::DocumentStart)));
    assert_eq!(c.selection(), Selection::caret(0));
    assert!(c.perform_action(TextAction::Extend(Movement::ParagraphEnd)));
    assert_eq!(c.selection(), Selection::new(0, 7));
    assert!(c.perform_action(TextAction::Delete(Movement::Backward)));
    assert_eq!(c.editor().raw_text(), "\nbaz");
    assert!(c.perform_action(TextAction::SelectAll));
    assert_eq!(c.selection().range(), 0..4);
    assert!(c.perform_action(TextAction::Move(Movement::DocumentEnd)));
    assert!(c.perform_action(TextAction::InsertLineBreak));
    assert_eq!(c.editor().raw_text(), "\nbaz\n");
    assert!(c.perform_action(TextAction::Delete(Movement::ParagraphStart)));
    assert!(c.perform_action(TextAction::Delete(Movement::DocumentStart)));
    assert_eq!(c.editor().raw_text(), "");
    assert!(!c.perform_action(TextAction::Paste));

    c.traits_mut().read_only = true;
    c.traits_mut().multiline = false;
    assert!(!c.perform_action(TextAction::InsertLineBreak));
    assert!(!c.perform_action(TextAction::Delete(Movement::Backward)));
}

#[test]
fn movement_queries_do_not_move_the_selection() {
    let mut c = client("foo bar\nbaz");
    c.set_selection(Selection::caret(5));
    assert_eq!(c.offset_for_movement(5.into(), Movement::DocumentStart), Some(0.into()));
    assert_eq!(c.offset_for_movement(5.into(), Movement::DocumentEnd), Some(11.into()));
    assert_eq!(c.offset_for_movement(0.into(), Movement::PageDown), None);
    if has_fonts(&mut c) {
        c.set_selection(Selection::caret(5));
        assert_eq!(c.offset_for_movement(5.into(), Movement::Forward), Some(6.into()));
        assert_eq!(c.offset_for_movement(5.into(), Movement::Backward), Some(4.into()));
        assert_eq!(c.offset_for_movement(5.into(), Movement::ParagraphStart), Some(0.into()));
        assert_eq!(c.offset_for_movement(5.into(), Movement::ParagraphEnd), Some(7.into()));
        assert_eq!(c.offset_for_movement(5.into(), Movement::WordBackward), Some(4.into()));
        assert_eq!(c.offset_for_movement(9.into(), Movement::Up), Some(1.into()));
    }
    assert_eq!(c.selection(), Selection::caret(5));
}

#[test]
fn geometry() {
    let mut c = client("abc\ndéf");
    if !has_fonts(&mut c) {
        return;
    }
    let bounds = c.bounds().unwrap();
    assert!(bounds.width() > 0.0 && bounds.height() > 0.0);

    // One rectangle per line, each covering its part of the range.
    let mut rects = Vec::new();
    c.rects_for_range(1..7, &mut |r| rects.push(r));
    assert_eq!(rects.len(), 2);
    assert_eq!(rects[0].range, 1..4);
    assert_eq!(rects[1].range, 4..7);
    assert!(rects[1].rect.y0 >= rects[0].rect.y1 - 0.5);
    assert_eq!(rects[1].rect.x0, 0.0);
    let union = c.rect_for_range(1..7).unwrap();
    assert_eq!(union, rects[0].rect.union(rects[1].rect));

    // Carets are zero-width and advance along the line.
    let a = c.rect_for_range(4..4).unwrap();
    let b = c.rect_for_range(5..5).unwrap();
    let e = c.rect_for_range(7..7).unwrap();
    assert_eq!(a.width(), 0.0);
    assert!(a.x0 < b.x0 && b.x0 < e.x0);
    assert_eq!(a.y0, rects[1].rect.y0);

    // Hit testing inverts the caret rectangles.
    for offset in [0, 1, 3, 4, 5, 7, 8] {
        let caret = c.rect_for_range(offset..offset).unwrap();
        let point = Point::new(caret.x0, (caret.y0 + caret.y1) / 2.0);
        assert_eq!(c.hit_test(point), Some(offset.into()));
    }
    assert_eq!(c.hit_test(Point::new(-50.0, -50.0)), Some(0.into()));
    assert_eq!(c.hit_test(Point::new(1e6, 1e6)), Some(8.into()));
}

#[test]
fn window_space_geometry() {
    let mut c = client("abc");
    if !has_fonts(&mut c) {
        return;
    }
    let local = c.rect_for_range(1..2).unwrap();
    let mut w = WindowSpace::new(c);
    w.set_origin(Point::new(40.0, 30.0));
    w.set_scale(2.0);
    let rect = w.rect_for_range(1..2).unwrap();
    assert_eq!(rect.x0, 40.0 + 2.0 * local.x0);
    assert_eq!(rect.y1, 30.0 + 2.0 * local.y1);
    let middle = Point::new(rect.x0 + 1.0, (rect.y0 + rect.y1) / 2.0);
    assert_eq!(w.hit_test(middle), Some(1.into()));
    // Edits through the wrapper reach the editor.
    w.commit_text("日");
    assert_eq!(w.inner().editor().raw_text(), "日abc");
}

#[test]
fn borrowed_form() {
    let mut editor = PlainEditor::<()>::new(16.0);
    let mut font_cx = FontContext::new();
    let mut layout_cx = LayoutContext::new();
    {
        let mut c = PlainEditorClient::new(&mut editor, &mut font_cx, &mut layout_cx);
        let client: &mut dyn TextInputClient = &mut c;
        client.set_composing_text("ni", None);
        client.commit_text("你");
    }
    assert_eq!(editor.raw_text(), "你");
    assert!(!editor.is_composing());
}

type Record = Arc<Mutex<Vec<TextInputUpdate>>>;

/// Report the client's changes to a record.
fn record(client: &mut Client) -> Record {
    let record = Record::default();
    client.set_update_sink(UpdateSink::new({
        let record = record.clone();
        move |update| record.lock().unwrap().push(update)
    }));
    record
}

fn updates(record: &Record) -> Vec<TextInputUpdate> {
    std::mem::take(&mut *record.lock().unwrap())
}

#[test]
fn changes_are_reported() {
    let mut c = client("日本語");
    let record = record(&mut c);

    c.replace(3..6, "é");
    assert_eq!(updates(&record), [TextInputUpdate::TextChanged(TextChange::new(3, "本", "é"))]);

    // Actions are one change each, with the range that the editor chose.
    c.set_selection(Selection::caret(5));
    assert!(c.perform_action(TextAction::Delete(Movement::Backward)));
    assert!(c.perform_action(TextAction::Delete(Movement::Forward)));
    c.set_selection(Selection::new(0, 3));
    assert!(c.perform_action(TextAction::InsertLineBreak));
    assert!(c.perform_action(TextAction::SelectAll));
    assert_eq!(updates(&record), [
        TextInputUpdate::SelectionChanged,
        TextInputUpdate::TextChanged(TextChange::new(3, "é", "")),
        TextInputUpdate::TextChanged(TextChange::new(3, "語", "")),
        TextInputUpdate::SelectionChanged,
        TextInputUpdate::TextChanged(TextChange::new(0, "日", "\n")),
        TextInputUpdate::SelectionChanged,
    ]);
    assert_eq!(c.text(0..c.len()), "\n");

    c.notify(TextInputUpdate::LayoutChanged);
    assert_eq!(updates(&record), [TextInputUpdate::LayoutChanged]);
}

#[test]
fn carets_at_a_soft_wrap() {
    let mut c = client("aaaa bbbb");
    if !has_fonts(&mut c) {
        return;
    }
    let width = c.rect_for_range(0..7).unwrap().width();
    c.editor_mut().set_width(Some(width as f32));
    let (start, end) = (Caret::from(5), Caret::new(5, Affinity::Upstream));

    // The same offset in two places.
    let (upper, lower) = (c.caret_rect(end).unwrap(), c.caret_rect(start).unwrap());
    assert!(upper.y0 < lower.y0 && upper.x0 > lower.x0, "{upper:?} {lower:?}");
    assert_eq!(c.rect_for_range(5..5), Some(lower));

    // Movements and hit tests say which.
    assert_eq!(c.offset_for_movement(2.into(), Movement::LineEnd), Some(end));
    assert_eq!(c.offset_for_movement(7.into(), Movement::LineStart), Some(start));
    assert_eq!(c.offset_for_movement(end, Movement::LineStart), Some(0.into()));
    assert_eq!(c.offset_for_movement(start, Movement::LineEnd), Some(9.into()));
    assert_eq!(c.offset_for_movement(start, Movement::Up), Some(0.into()));
    assert_eq!(c.hit_test(Point::new(1e6, upper.y0 + 1.0)), Some(end));
    assert_eq!(c.hit_test(Point::new(0.0, lower.y0 + 1.0)), Some(start));

    // The candidate window goes to the line with the caret.
    c.set_composition(Some(0..9));
    for (caret, line) in [(end, upper), (start, lower)] {
        c.set_selection(caret.into());
        let (position, _) = windo::text_input::cursor_area(&mut c);
        assert_eq!(position.to_physical::<f64>(1.0).y, line.y0);
    }
    c.set_composition(None);
    c.set_selection(Selection::caret(0));

    // The selection keeps it, and a change of only the affinity is a change.
    let record = record(&mut c);
    c.set_selection(start.into());
    assert_eq!(updates(&record), [TextInputUpdate::SelectionChanged]);
    c.set_selection(Selection::from(end));
    assert_eq!(c.selection(), Selection::from(end));
    assert_eq!(updates(&record), [TextInputUpdate::SelectionChanged]);
    // An input method that sets the same offsets does not move the caret to the other line.
    c.set_selection_offsets(5, 5);
    assert_eq!(c.selection(), Selection::from(end));
    c.perform_action(TextAction::Move(Movement::LineStart));
    assert_eq!(c.selection(), Selection::caret(0));
    c.perform_action(TextAction::Extend(Movement::LineEnd));
    assert_eq!(c.selection(), Selection::to_caret(0, end));

    // Where it makes no difference it is left out.
    c.set_selection(Selection::from(Caret::new(2, Affinity::Upstream)));
    assert_eq!(c.selection(), Selection::caret(2));
}

#[test]
fn a_read_only_field_refuses_edits() {
    let mut c = client("ab");
    c.traits_mut().read_only = true;
    let before = c.selection();
    assert!(!c.set_composing_text("ni", None).accepted);
    assert!(!c.delete_surrounding(1, 0).accepted);
    assert_eq!(c.text(0..c.len()), "ab");
    assert_eq!((c.selection(), c.composition()), (before, None));
}

#[test]
fn replacing_part_of_a_grapheme_cluster() {
    // An accent of a letter, and the joiner of an emoji sequence.
    for (old, range, new) in [
        ("e\u{301}a", 1..3, "ea"),
        ("👩\u{200d}🚀", 4..7, "👩🚀"),
        ("👩\u{200d}🚀", 7..11, "👩\u{200d}"),
    ] {
        let mut c = client(old);
        let record = record(&mut c);
        let removed = old[range.clone()].to_owned();
        let edit = c.commit_in(range.clone(), "");
        assert!(edit.accepted);
        assert_eq!(c.text(0..c.len()), new);
        let change = TextChange::new(range.start, &removed, "");
        assert_eq!(updates(&record)[0], TextInputUpdate::TextChanged(change));
    }
}

#[test]
fn logical_movement_in_mixed_text() {
    let text = "abc אבג xyz";
    let mut c = client(text);
    if !has_fonts(&mut c) {
        return;
    }
    let boundaries: Vec<_> = text.char_indices().map(|(i, _)| i).chain([text.len()]).collect();
    for pair in boundaries.windows(2) {
        let (before, after) = (pair[0], pair[1]);
        let (to_before, to_after) = (Some(before.into()), Some(after.into()));
        assert_eq!(c.offset_for_movement(after.into(), Movement::Backward), to_before);
        assert_eq!(c.offset_for_movement(before.into(), Movement::Forward), to_after);
        // Moving and extending go to the same place.
        c.set_selection(Selection::caret(after));
        c.perform_action(TextAction::Extend(Movement::Backward));
        assert_eq!((c.selection().anchor, c.selection().focus), (after, before));
        c.perform_action(TextAction::Move(Movement::Forward));
        assert_eq!(c.selection().focus, after);
        c.perform_action(TextAction::Move(Movement::Backward));
        assert_eq!(c.selection().focus, before);
    }
    let mut rtl = |range| {
        let mut rtl = None;
        c.rects_for_range(range, &mut |rect| rtl = Some(rect.rtl));
        rtl
    };
    assert_eq!((rtl(0..3), rtl(4..10), rtl(11..14)), (Some(false), Some(true), Some(false)));
}

#[test]
fn geometry_of_mixed_text() {
    // Shown as "abc גבא xyz", so what is selected is in two places.
    let mut c = client("abc אבג xyz");
    if !has_fonts(&mut c) {
        return;
    }
    let mut rects = Vec::new();
    c.rects_for_range(0..6, &mut |rect| rects.push(rect));
    let parts: Vec<_> = rects.iter().map(|rect| (rect.range.clone(), rect.rtl)).collect();
    assert_eq!(parts, [(0..4, false), (4..6, true)]);
    assert!(rects[0].rect.x1 < rects[1].rect.x0);

    // The candidate window goes to the part with the caret.
    c.set_composition(Some(0..6));
    for offset in [2, 4, 6] {
        c.set_selection(Selection::caret(offset));
        let caret = c.caret_rect(offset.into()).unwrap();
        let (position, size) = windo::text_input::cursor_area(&mut c);
        let (position, size) = (position.to_physical::<f64>(1.0), size.to_physical::<f64>(1.0));
        assert!(
            position.x <= caret.x0 + 1.0 && caret.x0 <= position.x + size.width + 1.0,
            "{offset}: {position:?} {size:?} {caret:?}"
        );
    }
    // All of it is one rectangle for each direction.
    let mut parts = Vec::new();
    c.rects_for_range(0..14, &mut |rect| parts.push((rect.range, rect.rtl)));
    assert_eq!(parts, [(0..4, false), (4..10, true), (10..14, false)]);
}
