//! Keyboard events as [`TextAction`]s.

use text_input_client::{
    Movement, TextAction, TextInputClient, TextInputClientExt, TextInputTraits,
};

use crate::event::KeyEvent;
use crate::keyboard::{Key, ModifiersState, NamedKey};

/// The editing action a key press conventionally means on this platform.
///
/// Enter gives [`TextAction::InsertLineBreak`]; whether it means that depends on the document, see
/// [`apply_key_event`].
pub fn action_for_key(key: &Key, modifiers: ModifiersState) -> Option<TextAction> {
    let shift = modifiers.shift_key();
    // The modifier for shortcuts, the one for moving by word, and the one for moving to the ends
    // of the line and document.
    let (command, word, far) = if cfg!(target_vendor = "apple") {
        (modifiers.meta_key(), modifiers.alt_key(), modifiers.meta_key())
    } else {
        // Control and Alt together are AltGr, which types text.
        let control = modifiers.control_key() && !modifiers.alt_key();
        (control, control, false)
    };
    let directed = |movement| {
        Some(if shift { TextAction::Extend(movement) } else { TextAction::Move(movement) })
    };
    match key {
        Key::Named(named) => match named {
            NamedKey::ArrowLeft if far => directed(Movement::LineStart),
            NamedKey::ArrowRight if far => directed(Movement::LineEnd),
            NamedKey::ArrowUp if far => directed(Movement::DocumentStart),
            NamedKey::ArrowDown if far => directed(Movement::DocumentEnd),
            NamedKey::ArrowLeft if word => directed(Movement::WordLeft),
            NamedKey::ArrowRight if word => directed(Movement::WordRight),
            NamedKey::ArrowLeft => directed(Movement::Left),
            NamedKey::ArrowRight => directed(Movement::Right),
            NamedKey::ArrowUp => directed(Movement::Up),
            NamedKey::ArrowDown => directed(Movement::Down),
            NamedKey::Home if command => directed(Movement::DocumentStart),
            NamedKey::End if command => directed(Movement::DocumentEnd),
            NamedKey::Home => directed(Movement::LineStart),
            NamedKey::End => directed(Movement::LineEnd),
            NamedKey::PageUp => directed(Movement::PageUp),
            NamedKey::PageDown => directed(Movement::PageDown),
            NamedKey::Backspace if far => Some(TextAction::Delete(Movement::LineStart)),
            NamedKey::Backspace if word => Some(TextAction::Delete(Movement::WordBackward)),
            NamedKey::Backspace => Some(TextAction::Delete(Movement::Backward)),
            NamedKey::Delete if word => Some(TextAction::Delete(Movement::WordForward)),
            NamedKey::Delete => Some(TextAction::Delete(Movement::Forward)),
            NamedKey::Enter => Some(TextAction::InsertLineBreak),
            NamedKey::Tab if shift => Some(TextAction::InsertBacktab),
            NamedKey::Tab => Some(TextAction::InsertTab),
            NamedKey::Escape => Some(TextAction::Cancel),
            NamedKey::Copy => Some(TextAction::Copy),
            NamedKey::Cut => Some(TextAction::Cut),
            NamedKey::Paste => Some(TextAction::Paste),
            NamedKey::Undo => Some(TextAction::Undo),
            NamedKey::Redo => Some(TextAction::Redo),
            _ => None,
        },
        Key::Character(c) if command => match c.to_lowercase().as_str() {
            "a" => Some(TextAction::SelectAll),
            "c" => Some(TextAction::Copy),
            "x" => Some(TextAction::Cut),
            "v" => Some(TextAction::Paste),
            "z" if shift => Some(TextAction::Redo),
            "z" => Some(TextAction::Undo),
            "y" if !cfg!(target_vendor = "apple") => Some(TextAction::Redo),
            _ => None,
        },
        _ => None,
    }
}

/// What an action from [`action_for_key`] means in a field with these traits.
pub(super) fn action_in_field(action: TextAction, traits: &TextInputTraits) -> TextAction {
    match action {
        TextAction::InsertLineBreak if !traits.multiline => TextAction::Submit(traits.enter_key),
        action => action,
    }
}

/// Apply a key press to `client`: an editing action if the key means one, otherwise the text it
/// produces.
///
/// Enter submits a field that does not take line breaks.
///
/// Returns whether the event was used. Events arriving while a composition is in progress
/// belong to the input method and are left alone, as are key releases.
pub fn apply_key_event(
    client: &mut dyn TextInputClient,
    event: &KeyEvent,
    modifiers: ModifiersState,
) -> bool {
    if !event.state.is_pressed() || client.composition().is_some() {
        return false;
    }
    if let Some(action) = action_for_key(&event.logical_key, modifiers) {
        let action = action_in_field(action, &client.traits());
        if client.perform_action(action) {
            return true;
        }
        if !matches!(action, TextAction::InsertLineBreak | TextAction::InsertTab) {
            return false;
        }
    }
    let alt_gr = !cfg!(target_vendor = "apple") && modifiers.alt_key();
    if (modifiers.control_key() && !alt_gr) || modifiers.meta_key() {
        return false;
    }
    match &event.text {
        Some(text) if !text.chars().any(|c| c.is_control() && c != '\t') => {
            if client.traits().read_only {
                return false;
            }
            client.commit_text(text);
            true
        },
        _ => false,
    }
}
