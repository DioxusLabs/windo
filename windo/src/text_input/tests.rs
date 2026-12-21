use dpi::{PhysicalPosition, PhysicalSize, Position, Size};
use text_input_client::{
    Movement, Point, Purpose, Selection, SimpleDocument, TextAction, TextInputClient,
    TextInputTraits, TextInputUpdate, WindowSpace,
};
use winit_core::event::Ime;
use winit_core::keyboard::{Key, ModifiersState, NamedKey};
use winit_core::window::{ImeHint, ImePurpose, ImeRequest, ImeSurroundingText};

use super::*;
use crate::app::plan_requests;

fn doc(text: &str, selection: Selection) -> SimpleDocument {
    let mut doc = SimpleDocument::new(text);
    doc.set_selection(selection);
    doc
}

fn preedit(text: &str, cursor: Option<(usize, usize)>) -> Ime {
    Ime::Preedit(text.to_owned(), cursor)
}

fn commit(text: &str) -> Ime {
    Ime::Commit(text.to_owned())
}

fn changed(range: std::ops::Range<usize>, new_len: usize) -> Option<TextInputUpdate> {
    Some(TextInputUpdate::TextChanged { range, new_len })
}

#[test]
fn preedit_then_commit_multi_byte() {
    let mut d = doc("ab", Selection::caret(1));
    // What winit's X11 backend sends for typing "nihon" and accepting "日本".
    assert_eq!(apply_ime_event(&mut d, &Ime::Enabled), None);
    assert_eq!(apply_ime_event(&mut d, &preedit("", None)), None);
    assert_eq!(apply_ime_event(&mut d, &preedit("に", Some((3, 3)))), changed(1..1, 3));
    assert_eq!(d.as_str(), "aにb");
    assert_eq!(d.composition(), Some(1..4));
    assert_eq!(d.selection(), Selection::caret(4));

    assert_eq!(apply_ime_event(&mut d, &preedit("にほん", Some((3, 6)))), changed(1..4, 9));
    assert_eq!(d.as_str(), "aにほんb");
    assert_eq!(d.composition(), Some(1..10));
    assert_eq!(d.selection(), Selection::new(4, 7));

    assert_eq!(apply_ime_event(&mut d, &preedit("", None)), changed(1..10, 0));
    assert_eq!(d.as_str(), "ab");
    assert_eq!(d.composition(), None);
    assert_eq!(apply_ime_event(&mut d, &commit("日本")), changed(1..1, 6));
    assert_eq!(d.as_str(), "a日本b");
    assert_eq!(d.composition(), None);
    assert_eq!(d.selection(), Selection::caret(7));
}

#[test]
fn commit_replaces_the_composition_directly() {
    // Wayland commits without clearing the preedit first.
    let mut d = doc("", Selection::caret(0));
    apply_ime_event(&mut d, &preedit("han'yu", None));
    assert_eq!(d.selection(), Selection::caret(6));
    assert_eq!(apply_ime_event(&mut d, &commit("汉语")), changed(0..6, 6));
    assert_eq!(d.as_str(), "汉语");
    assert_eq!(d.composition(), None);
    assert_eq!(d.selection(), Selection::caret(6));
}

#[test]
fn composition_is_cancelled() {
    let mut d = doc("né", Selection::caret(3));
    apply_ime_event(&mut d, &preedit("한", None));
    assert_eq!(d.as_str(), "né한");
    // By the input method going away.
    assert_eq!(apply_ime_event(&mut d, &Ime::Disabled), changed(3..6, 0));
    assert_eq!(d.as_str(), "né");
    assert_eq!(d.composition(), None);
    assert_eq!(d.selection(), Selection::caret(3));
    assert_eq!(apply_ime_event(&mut d, &Ime::Disabled), None);
    // By an empty preedit.
    apply_ime_event(&mut d, &preedit("한", None));
    apply_ime_event(&mut d, &preedit("", None));
    assert_eq!(d.as_str(), "né");
    assert_eq!(d.composition(), None);
}

#[test]
fn selection_is_replaced_by_commit_and_by_preedit() {
    let mut d = doc("héllo wörld", Selection::new(13, 7));
    assert_eq!(apply_ime_event(&mut d, &commit("世界")), changed(7..13, 6));
    assert_eq!(d.as_str(), "héllo 世界");
    assert_eq!(d.selection(), Selection::caret(13));

    d.set_selection(Selection::new(0, 6));
    assert_eq!(apply_ime_event(&mut d, &preedit("こ", None)), changed(0..6, 3));
    assert_eq!(d.as_str(), "こ 世界");
    assert_eq!(d.composition(), Some(0..3));
}

#[test]
fn delete_surrounding_across_non_ascii() {
    let delete = |before_bytes, after_bytes| Ime::DeleteSurrounding { before_bytes, after_bytes };
    let mut d = doc("aé日😀b", Selection::caret(6));
    assert_eq!(apply_ime_event(&mut d, &delete(3, 4)), changed(3..10, 0));
    assert_eq!(d.as_str(), "aéb");
    assert_eq!(d.selection(), Selection::caret(3));
    assert_eq!(apply_ime_event(&mut d, &delete(0, 0)), None);

    // Around a composition, which is kept (as is the selection inside it).
    let mut d = doc("日本テキスト", Selection::caret(6));
    apply_ime_event(&mut d, &preedit("ご", None));
    assert_eq!(apply_ime_event(&mut d, &delete(3, 6)), changed(3..15, 3));
    assert_eq!(d.as_str(), "日ごスト");
    assert_eq!(d.composition(), Some(3..6));
    assert_eq!(d.selection(), Selection::caret(6));
    assert_eq!(apply_ime_event(&mut d, &commit("語")), changed(3..6, 3));
    assert_eq!(d.as_str(), "日語スト");
}

#[test]
fn surrounding_text_excludes_the_preedit() {
    let mut d = doc("foobar", Selection::caret(3));
    let s = surrounding_text(&d);
    assert_eq!((s.text(), s.cursor(), s.anchor()), ("foobar", 3, 3));

    apply_ime_event(&mut d, &preedit("baz", None));
    assert_eq!(d.as_str(), "foobazbar");
    let s = surrounding_text(&d);
    assert_eq!((s.text(), s.cursor(), s.anchor()), ("foobar", 3, 3));

    // A selection keeps its direction.
    let d = doc("日本語", Selection::new(6, 3));
    let s = surrounding_text(&d);
    assert_eq!((s.text(), s.cursor(), s.anchor()), ("日本語", 3, 6));
    let d = doc("日本語", Selection::new(3, 6));
    let s = surrounding_text(&d);
    assert_eq!((s.cursor(), s.anchor()), (6, 3));
}

#[test]
fn surrounding_text_is_an_excerpt_of_long_documents() {
    let text = "日本語😀".repeat(2000);
    let caret = 13 * 1000;
    let d = doc(&text, Selection::caret(caret));
    let s = surrounding_text(&d);
    assert!(s.text().len() < ImeSurroundingText::MAX_TEXT_BYTES);
    assert!(s.text().len() > ImeSurroundingText::MAX_TEXT_BYTES - 32);
    assert_eq!(s.cursor(), s.anchor());
    assert_eq!(&text[caret - s.cursor()..caret], &s.text()[..s.cursor()]);
    assert_eq!(&text[caret..][..s.text().len() - s.cursor()], &s.text()[s.cursor()..]);

    // A selection that fits is kept whole; one that does not is reduced to its caret.
    let d = doc(&text, Selection::new(13_000, 13_013));
    let s = surrounding_text(&d);
    assert_eq!(&s.text()[s.anchor()..s.cursor()], "日本語😀");
    let d = doc(&text, Selection::new(26, 13_000));
    let s = surrounding_text(&d);
    assert_eq!(s.cursor(), s.anchor());
    assert_eq!(&s.text()[s.cursor()..][..13], "日本語😀");
    assert!(s.cursor() > 1000);

    // At the ends of the document.
    let d = doc(&text, Selection::caret(0));
    assert_eq!(surrounding_text(&d).cursor(), 0);
    let d = doc(&text, Selection::caret(text.len()));
    let s = surrounding_text(&d);
    assert_eq!(s.cursor(), s.text().len());
}

#[test]
fn cursor_area_follows_caret_and_composition() {
    // `SimpleDocument` lays text out in 10x20 cells.
    let mut w = WindowSpace::new(doc("ab\ncd", Selection::caret(4)));
    w.set_origin(Point::new(100.0, 50.0));
    w.set_scale(2.0);
    let area = |x: f64, y: f64, w: f64, h: f64| -> (Position, Size) {
        (PhysicalPosition::new(x, y).into(), PhysicalSize::new(w, h).into())
    };
    assert_eq!(cursor_area(&mut w), area(120.0, 90.0, 0.0, 40.0));

    // The composition's line, not just the caret.
    apply_ime_event(&mut w, &preedit("xyz", Some((1, 1))));
    assert_eq!(w.inner().as_str(), "ab\ncxyzd");
    assert_eq!(cursor_area(&mut w), area(120.0, 90.0, 60.0, 40.0));

    let data = ime_request_data(&mut w);
    assert_eq!(data.cursor_area, Some(area(120.0, 90.0, 60.0, 40.0)));
    assert_eq!(data.surrounding_text.unwrap().text(), "ab\ncd");
    assert!(data.hint_and_purpose.is_some());
}

#[test]
fn traits_map_to_hint_and_purpose() {
    let mut traits = TextInputTraits::default();
    assert_eq!(
        hint_and_purpose(&traits),
        (
            ImeHint::COMPLETION | ImeHint::SPELLCHECK | ImeHint::AUTO_CAPITALIZATION,
            ImePurpose::Normal
        )
    );
    traits.multiline = true;
    traits.spell_check = false;
    traits.purpose = Purpose::Email;
    assert_eq!(
        hint_and_purpose(&traits),
        (
            ImeHint::COMPLETION | ImeHint::AUTO_CAPITALIZATION | ImeHint::MULTILINE,
            ImePurpose::Email
        )
    );
    traits.purpose = Purpose::Password;
    traits.multiline = false;
    assert_eq!(
        hint_and_purpose(&traits),
        (ImeHint::HIDDEN_TEXT | ImeHint::SENSITIVE_DATA, ImePurpose::Password)
    );
    traits.purpose = Purpose::Search;
    assert_eq!(hint_and_purpose(&traits).1, ImePurpose::Normal);
}

#[test]
fn requests_enable_update_and_disable() {
    let mut d = doc("ab", Selection::caret(1));
    let first = ime_request_data(&mut d);

    // Disabled, nothing wanted.
    assert_eq!(plan_requests(None, false, None), (false, None));
    // Enable carries the initial state.
    let (disable, request) = plan_requests(None, false, Some(&first));
    assert!(!disable);
    let Some(ImeRequest::Enable(enable)) = request else {
        panic!("expected enable, got {request:?}");
    };
    assert_eq!(enable.request_data(), &first);
    assert!(enable.capabilities().surrounding_text());
    assert!(enable.capabilities().cursor_area());
    assert!(enable.capabilities().hint_and_purpose());

    // Unchanged: nothing is sent.
    assert_eq!(plan_requests(Some(&first), false, Some(&first)), (false, None));
    // Changed: an update.
    apply_ime_event(&mut d, &commit("日"));
    let second = ime_request_data(&mut d);
    assert_ne!(first, second);
    assert_eq!(
        plan_requests(Some(&first), false, Some(&second)),
        (false, Some(ImeRequest::Update(second.clone())))
    );
    // Reset: disable, then enable again.
    let (disable, request) = plan_requests(Some(&first), true, Some(&second));
    assert!(disable);
    assert!(matches!(request, Some(ImeRequest::Enable(_))));
    // No longer wanted.
    assert_eq!(plan_requests(Some(&second), false, None), (true, None));
}

#[test]
fn keys_map_to_actions() {
    let none = ModifiersState::empty();
    let shift = ModifiersState::SHIFT;
    let named = |key| Key::Named(key);
    assert_eq!(
        action_for_key(&named(NamedKey::ArrowLeft), none),
        Some(TextAction::Move(Movement::Left))
    );
    assert_eq!(
        action_for_key(&named(NamedKey::ArrowDown), shift),
        Some(TextAction::Extend(Movement::Down))
    );
    assert_eq!(
        action_for_key(&named(NamedKey::Backspace), none),
        Some(TextAction::Delete(Movement::Backward))
    );
    assert_eq!(action_for_key(&named(NamedKey::Enter), none), Some(TextAction::InsertLineBreak));
    assert_eq!(action_for_key(&named(NamedKey::F1), none), None);
    assert_eq!(action_for_key(&Key::Character("a".into()), none), None);
    let command =
        if cfg!(target_vendor = "apple") { ModifiersState::META } else { ModifiersState::CONTROL };
    assert_eq!(action_for_key(&Key::Character("A".into()), command), Some(TextAction::SelectAll));
    assert_eq!(
        action_for_key(&Key::Character("z".into()), command | shift),
        Some(TextAction::Redo)
    );
}

#[test]
fn requests_accumulate_per_window() {
    use winit_core::window::WindowId;

    use super::window_ext::{forget_requests, push_request, take_requests};
    use crate::app::Request;

    let (a, b) = (WindowId::from_raw(1), WindowId::from_raw(2));
    push_request(a, &Request::Start);
    push_request(a, &Request::Changed(TextInputUpdate::SelectionChanged));
    push_request(b, &Request::Stop);
    push_request(b, &Request::Changed(TextInputUpdate::Reset));
    forget_requests(b);

    let taken = take_requests();
    assert_eq!(taken.len(), 1);
    let (window, pending) = taken[0];
    assert_eq!(window, a);
    // Starting while the input method may be composing for another field discards its state.
    assert_eq!((pending.active, pending.changed, pending.reset), (Some(true), true, true));
    assert!(take_requests().is_empty());
}
