use sctk::reexports::protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    ChangeCause, ZwpTextInputV3,
};
use windo_core::text_input::TextInputUpdate;
use windo_core::text_input::text_input_client::PendingUpdates;
use windo_core::window::{ImeCapabilities, ImeRequest, ImeRequestData, ImeRequestError};

use super::WindowState;
use crate::seat::{TextInputClientState, ZwpTextInputV3Ext};

/// The text input of a window whose application has a document for it.
#[derive(Debug)]
pub(crate) struct DocumentState {
    /// The input method is enabled for the document: `text_input_state` describes it.
    pub(crate) active: bool,
    /// What the application reported and the input method has not been told yet.
    pub(crate) updates: PendingUpdates,
    /// How much of the revision of `updates` is from edits of the input method itself.
    pub(crate) own_revisions: u64,
    /// The application asked for the on-screen keyboard.
    pub(crate) show_keyboard: bool,
    /// The input method is composing text, going by its edits.
    pub(crate) composing: bool,
    /// The document didn't do what the input method asked for.
    pub(crate) out_of_step: Option<OutOfStep>,
    /// `text_input_state` is newer than what the input method was last told.
    unsent: bool,
}

impl Default for DocumentState {
    fn default() -> Self {
        let mut updates = PendingUpdates::new();
        // Whether there is a document is not known yet.
        updates.push(TextInputUpdate::Reset);
        Self {
            active: false,
            updates,
            own_revisions: 0,
            show_keyboard: false,
            composing: false,
            out_of_step: None,
            unsent: false,
        }
    }
}

impl DocumentState {
    /// `Window::text_input_changed`.
    pub(crate) fn report(&mut self, update: TextInputUpdate) {
        if update == TextInputUpdate::Reset {
            // That was about the last document.
            self.show_keyboard = false;
        }
        self.updates.push(update);
    }

    /// What the input method works on now.
    pub(crate) fn target(&self) -> EditTarget {
        EditTarget {
            document: self.active.then(|| self.updates.generation()),
            text: self.updates.revision() - self.own_revisions,
        }
    }
}

/// What an edit of the input method is for, from when the input method sent it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EditTarget {
    /// The generation of the document, or `None` if the application had none and uses `Ime`
    /// events.
    pub document: Option<u64>,
    /// Another number after every change to the text that the input method didn't make.
    pub text: u64,
}

/// How to get an input method back in line with a document that didn't do what it asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum OutOfStep {
    /// Send it the state, even if that is the same as before.
    Resend,
    /// Make it drop its own state.
    Restart,
}

/// What to tell the input method, besides the state of the document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DocumentChanges {
    /// The input method has to drop its state.
    pub reset: bool,
    /// Send the state even if it is the same as before.
    pub resend: bool,
    /// The application asked for the on-screen keyboard.
    pub show_keyboard: bool,
}

/// Who made a change to the document that the input method is told about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChangeSource {
    Application,
    /// The input method. `up_to_date` says whether it made the change knowing the last state it
    /// was sent; if not, the protocol doesn't allow to send a new state in response.
    InputMethod {
        up_to_date: bool,
    },
}

impl WindowState {
    /// Whether the IME is allowed.
    #[inline]
    pub fn ime_allowed(&self) -> Option<ImeCapabilities> {
        self.text_input_state.as_ref().map(|state| state.capabilities())
    }

    pub(crate) fn text_input_state(&self) -> Option<&TextInputClientState> {
        self.text_input_state.as_ref()
    }

    /// Atomically update input method state.
    ///
    /// Returns `None` if an input method state haven't changed. Alternatively `Some(true)` and
    /// `Some(false)` is returned respectfully.
    pub fn request_ime_update(
        &mut self,
        request: ImeRequest,
    ) -> Result<Option<bool>, ImeRequestError> {
        let state_change = match request {
            ImeRequest::Enable(enable) => {
                let (capabilities, request_data) = enable.into_raw();

                if self.text_input_state.is_some() {
                    return Err(ImeRequestError::AlreadyEnabled);
                }

                self.text_input_state = Some(TextInputClientState::new(
                    capabilities,
                    request_data,
                    self.scale_factor(),
                ));
                true
            },
            ImeRequest::Update(request_data) => {
                let scale_factor = self.scale_factor();
                if let Some(text_input_state) = self.text_input_state.as_mut() {
                    text_input_state.update(request_data, scale_factor);
                } else {
                    return Err(ImeRequestError::NotEnabled);
                }
                false
            },
            ImeRequest::Disable => {
                self.text_input_state = None;
                true
            },
            _ => return Err(ImeRequestError::NotSupported),
        };

        // Only one input method may be active per (seat, surface),
        // but there may be multiple seats focused on a surface,
        // resulting in multiple text input objects.
        //
        // WARNING: this doesn't actually handle different seats with independent cursors. There's
        // no API to set a per-seat input method state, so they all share a single state.
        for text_input in &self.text_inputs {
            text_input.set_state(self.text_input_state.as_ref(), state_change);
        }

        if state_change { Ok(Some(self.text_input_state.is_some())) } else { Ok(None) }
    }

    /// Whether the input method is enabled for a document of the application.
    pub(crate) fn has_text_input_document(&self) -> bool {
        self.document.active
    }

    /// Tell the input method about the application's document, or that there is none anymore.
    pub(crate) fn update_document(
        &mut self,
        data: Option<ImeRequestData>,
        changes: DocumentChanges,
        source: ChangeSource,
    ) {
        let Some(data) = data else {
            if std::mem::take(&mut self.document.active) {
                self.document.unsent = false;
                self.text_input_state = None;
                self.disable_text_inputs();
            }
            return;
        };

        let capabilities = ImeCapabilities::new()
            .with_hint_and_purpose()
            .with_cursor_area()
            .with_surrounding_text();
        let state = TextInputClientState::new(capabilities, data, self.scale_factor());
        let previous = self.text_input_state.replace(state);
        let state = self.text_input_state.as_ref().unwrap();

        let was_active = std::mem::replace(&mut self.document.active, true);
        if !was_active || changes.reset {
            self.document.unsent = false;
            // Disabling is what makes an input method drop its state.
            if previous.is_some() {
                self.disable_text_inputs();
            }
            for text_input in &self.text_inputs {
                text_input.set_state(self.text_input_state.as_ref(), true);
                text_input.ignore_earlier_events();
            }
            return;
        }

        let changed = self.document.unsent || changes.resend || previous.as_ref() != Some(state);
        if source == (ChangeSource::InputMethod { up_to_date: false }) {
            self.document.unsent = changed;
            return;
        }
        self.document.unsent = false;
        if !changed && !changes.show_keyboard {
            return;
        }

        let text_changed = previous
            .is_some_and(|previous| previous.surrounding_text() != state.surrounding_text());
        for text_input in &self.text_inputs {
            if source == ChangeSource::Application && text_changed {
                text_input.set_text_change_cause(ChangeCause::Other);
            }
            // There is no request to show the on-screen keyboard. Compositors show it when the
            // text input is enabled, also if it already was.
            text_input.set_state(Some(state), changes.show_keyboard);
        }
    }

    fn disable_text_inputs(&self) {
        for text_input in &self.text_inputs {
            text_input.set_state(None, false);
        }
    }

    /// Register text input on the top-level.
    #[inline]
    pub fn text_input_entered(&mut self, text_input: &ZwpTextInputV3) {
        if !self.text_inputs.iter().any(|t| t == text_input) {
            self.text_inputs.push(text_input.clone());
        }
    }

    /// The text input left the top-level.
    #[inline]
    pub fn text_input_left(&mut self, text_input: &ZwpTextInputV3) {
        if let Some(position) = self.text_inputs.iter().position(|t| t == text_input) {
            self.text_inputs.remove(position);
        }
    }
}
