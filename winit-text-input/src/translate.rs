//! Translation between winit's push-model IME types and [`TextInputClient`].

use std::ops::Range;

use dpi::{PhysicalPosition, PhysicalSize, Position, Size};
use text_input_client::{
    AutoCapitalize, Purpose, Rect, TextInputClient, TextInputClientExt, TextInputTraits,
    TextInputUpdate,
};
use winit_core::event::Ime;
use winit_core::window::{ImeHint, ImePurpose, ImeRequestData, ImeSurroundingText};

/// Apply an [`Ime`] event to `client`.
///
/// Returns what changed, if anything did.
pub fn apply_ime_event(client: &mut dyn TextInputClient, event: &Ime) -> Option<TextInputUpdate> {
    match event {
        Ime::Enabled => None,
        Ime::Preedit(text, cursor) => {
            if text.is_empty() && client.composition().is_none() {
                // Backends send an empty preedit at the start and end of every composition.
                return None;
            }
            let range = client.replacement_range();
            let cursor = cursor.map(|(start, end)| start..end);
            client.set_composing_text(text, cursor);
            Some(TextInputUpdate::TextChanged { range, new_len: text.len() })
        },
        Ime::Commit(text) => {
            let range = client.replacement_range();
            client.commit_text(text);
            Some(TextInputUpdate::TextChanged { range, new_len: text.len() })
        },
        Ime::DeleteSurrounding { before_bytes, after_bytes } => {
            let len = client.len();
            let mut kept = client.replacement_range();
            let selection = client.selection().range();
            kept = kept.start.min(selection.start)..kept.end.max(selection.end);
            client.delete_surrounding(*before_bytes, *after_bytes);
            let removed = len - client.len();
            if removed == 0 {
                return None;
            }
            // Report one range covering both deletions and the text kept between them.
            let range = kept.start.saturating_sub(*before_bytes)
                ..kept.end.saturating_add(*after_bytes).min(len);
            Some(TextInputUpdate::TextChanged {
                new_len: range.len().saturating_sub(removed),
                range,
            })
        },
        Ime::Disabled => {
            let range = client.composition()?;
            client.cancel_composition();
            Some(TextInputUpdate::TextChanged { range, new_len: 0 })
        },
    }
}

/// Everything winit can tell an input method about `client`.
pub fn ime_request_data(client: &mut dyn TextInputClient) -> ImeRequestData {
    let (hint, purpose) = hint_and_purpose(&client.traits());
    let (position, size) = cursor_area(client);
    ImeRequestData::default()
        .with_hint_and_purpose(hint, purpose)
        .with_cursor_area(position, size)
        .with_surrounding_text(surrounding_text(client))
}

/// winit's hint and purpose for a set of [`TextInputTraits`].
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
        // winit has no search purpose.
        _ => ImePurpose::Normal,
    };
    let mut hint = ImeHint::NONE;
    let secret = matches!(traits.purpose, Purpose::Password | Purpose::Pin);
    if secret {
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
    let focus = client.selection().focus;
    let mut area: Option<Rect> = None;
    if let Some(composition) = client.composition() {
        let mut first = None;
        client.rects_for_range(composition, &mut |line| {
            first.get_or_insert(line.rect);
            if line.range.start <= focus && focus <= line.range.end {
                area = Some(line.rect);
            }
        });
        area = area.or(first);
    }
    let area = area.or_else(|| client.rect_for_range(focus..focus)).unwrap_or_default();
    (
        PhysicalPosition::new(area.x0, area.y0).into(),
        PhysicalSize::new(area.width(), area.height()).into(),
    )
}

/// The text around the selection, without the text being composed, cut to what winit accepts.
pub fn surrounding_text(client: &dyn TextInputClient) -> ImeSurroundingText {
    // `ImeSurroundingText` rejects 4000 bytes and more; leave room for rounding the ends of the
    // excerpt out to `char` boundaries.
    const BUDGET: usize = ImeSurroundingText::MAX_TEXT_BYTES - 16;

    let composition = client.composition();
    let selection = client.selection();
    let piece = |range: Range<usize>| excluding(client, range, composition.as_ref());

    let selected = piece(selection.range());
    let (selected, start, end) = if selected.len() <= BUDGET {
        (selected, selection.start(), selection.end())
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
    ImeSurroundingText::new(text, cursor, anchor)
        .unwrap_or_else(|_| ImeSurroundingText::new(String::new(), 0, 0).unwrap())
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
