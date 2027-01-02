//! Translation between the push-model IME types and [`TextInputClient`].

use std::ops::Range;

use dpi::{PhysicalPosition, PhysicalSize, Position, Size};
use text_input_client::{
    AutoCapitalize, Edit, Purpose, Rect, TextInputClient, TextInputClientExt, TextInputTraits,
};

use crate::event::Ime;
use crate::window::{ImeHint, ImePurpose, ImeRequestData, ImeSurroundingText};

/// Apply an [`Ime`] event to `client`.
///
/// Returns the edit that the event asked for, if any, for [`PendingUpdates::acknowledge`].
///
/// A [`Preedit`](Ime::Preedit) without a cursor puts the caret at the end of the composition. That
/// it should be hidden is lost.
///
/// [`PendingUpdates::acknowledge`]: text_input_client::PendingUpdates::acknowledge
pub fn apply_ime_event(client: &mut dyn TextInputClient, event: &Ime) -> Option<Edit> {
    match event {
        Ime::Enabled => None,
        // Backends send an empty preedit at the start and end of every composition.
        Ime::Preedit(text, _) if text.is_empty() && client.composition().is_none() => None,
        Ime::Preedit(text, cursor) => {
            Some(client.set_composing_text(text, cursor.map(|(start, end)| start..end)))
        },
        Ime::Commit(text) => Some(client.commit_text(text)),
        Ime::DeleteSurrounding { before_bytes, after_bytes } => {
            Some(client.delete_surrounding(*before_bytes, *after_bytes))
        },
        Ime::Disabled => client.composition().map(|_| client.cancel_composition()),
    }
}

/// Everything Windo can tell an input method about `client`.
pub fn ime_request_data(client: &mut dyn TextInputClient) -> ImeRequestData {
    let (hint, purpose) = hint_and_purpose(&client.traits());
    let (position, size) = cursor_area(client);
    ImeRequestData::default()
        .with_hint_and_purpose(hint, purpose)
        .with_cursor_area(position, size)
        .with_surrounding_text(surrounding_text(client))
}

/// The hint and purpose for a set of [`TextInputTraits`].
pub fn hint_and_purpose(traits: &TextInputTraits) -> (ImeHint, ImePurpose) {
    let purpose = match traits.purpose {
        Purpose::Password => ImePurpose::Password,
        Purpose::Pin => ImePurpose::Pin,
        Purpose::Number => ImePurpose::Number,
        Purpose::Phone => ImePurpose::Phone,
        Purpose::Url => ImePurpose::Url,
        Purpose::Email => ImePurpose::Email,
        Purpose::Date => ImePurpose::Date,
        Purpose::Time => ImePurpose::Time,
        Purpose::DateTime => ImePurpose::DateTime,
        Purpose::Terminal => ImePurpose::Terminal,
        // There is no search purpose.
        _ => ImePurpose::Normal,
    };
    let mut hint = ImeHint::NONE;
    if traits.is_secret() {
        hint |= ImeHint::HIDDEN_TEXT | ImeHint::SENSITIVE_DATA;
    } else {
        hint.set(ImeHint::COMPLETION, traits.suggestions);
        hint.set(ImeHint::SPELLCHECK, traits.spell_check);
        match traits.auto_capitalize {
            AutoCapitalize::None => {},
            AutoCapitalize::Words => hint |= ImeHint::AUTO_CAPITALIZATION | ImeHint::TITLECASE,
            AutoCapitalize::Characters => {
                hint |= ImeHint::AUTO_CAPITALIZATION | ImeHint::UPPERCASE;
            },
            _ => hint |= ImeHint::AUTO_CAPITALIZATION,
        }
    }
    hint.set(ImeHint::MULTILINE, traits.multiline);
    (hint, purpose)
}

/// The area the input method should keep visible, and place its candidate window next to: the
/// line of the composition that the caret is on, or the caret itself.
pub fn cursor_area(client: &mut dyn TextInputClient) -> (Position, Size) {
    let caret = client.selection().focus_caret();
    let focus = caret.offset;
    let caret = client.caret_rect(caret);
    let mut area: Option<Rect> = None;
    if let Some(composition) = client.composition() {
        // How far the caret is from `area`, which is a part of the line that it is on.
        let mut nearest = f64::INFINITY;
        let (mut first, mut at_focus) = (None, None);
        client.rects_for_range(composition, &mut |part| {
            let rect = part.rect;
            first.get_or_insert(rect);
            if focus < part.range.start || part.range.end < focus {
                return;
            }
            at_focus = Some(rect);
            // The same offset can be at the end of one line and the start of the next, or on the
            // far sides of text of two directions, but the caret is in one place.
            let Some(caret) = caret else { return };
            let middle = (caret.y0 + caret.y1) / 2.0;
            let distance = (rect.x0 - caret.x0).max(caret.x0 - rect.x1).max(0.0);
            if rect.y0 <= middle && middle < rect.y1 && distance < nearest {
                (area, nearest) = (Some(rect), distance);
            }
        });
        area = match caret {
            // Allow for rounding. Farther away is not where the user is typing.
            Some(caret) if at_focus.is_some() => area.filter(|_| nearest <= 1.0).or(Some(caret)),
            _ => at_focus.or(first),
        };
    }
    let area = area.or(caret).unwrap_or_default();
    (
        PhysicalPosition::new(area.x0, area.y0).into(),
        PhysicalSize::new(area.width(), area.height()).into(),
    )
}

/// The text around the selection, without the text being composed, cut to what Windo accepts.
///
/// For a [secret](TextInputTraits::is_secret) there is none.
pub fn surrounding_text(client: &dyn TextInputClient) -> ImeSurroundingText {
    let none = || ImeSurroundingText::new(String::new(), 0, 0).expect("offsets in the text");
    if client.traits().is_secret() {
        return none();
    }

    // `ImeSurroundingText` rejects 4000 bytes and more; leave room for rounding the ends of the
    // excerpt out to `char` boundaries.
    const BUDGET: usize = ImeSurroundingText::MAX_TEXT_BYTES - 16;

    let composition = client.composition();
    let selection = client.selection();
    let piece = |range: Range<usize>| excluding(client, range, composition.as_ref());

    // Measured before reading it: everything may be selected.
    let composed = composition.clone().map_or(0, |composition| {
        let start = composition.start.max(selection.start());
        composition.end.min(selection.end()).saturating_sub(start)
    });
    let (selected, start, end) = if selection.range().len() - composed <= BUDGET {
        (piece(selection.range()), selection.start(), selection.end())
    } else {
        // The selection does not fit: describe just the caret.
        (String::new(), selection.focus, selection.focus)
    };
    let around = (BUDGET - selected.len()) / 2;
    let before = piece(start.saturating_sub(around)..start);
    let after = piece(end..end.saturating_add(around).min(client.len()));

    let near = before.len();
    let far = near + selected.len();
    let (cursor, anchor) =
        if selection.focus <= selection.anchor { (near, far) } else { (far, near) };
    let text = before + &selected + &after;
    ImeSurroundingText::new(text, cursor, anchor).unwrap_or_else(|_| none())
}

/// The text in `range` that is not in `excluded`.
fn excluding(
    client: &dyn TextInputClient,
    range: Range<usize>,
    excluded: Option<&Range<usize>>,
) -> String {
    let mut out = String::new();
    let mut push = |range: Range<usize>| {
        if range.start < range.end {
            out.push_str(&client.text(range));
        }
    };
    match excluded {
        Some(excluded) if excluded.start < range.end && range.start < excluded.end => {
            push(range.start..excluded.start);
            push(excluded.end..range.end);
        },
        _ => push(range),
    }
    out
}
