//! Text input on the application's document, see [`ApplicationHandler::text_input`].
//!
//! The Wayland event callbacks have no access to the application, so what the input methods do is
//! queued with the other events and applied to the document when its turn comes. The input methods
//! are told of the document's state after that, and at the end of every iteration of the loop.

use std::sync::{Arc, Mutex};

use windo_core::application::ApplicationHandler;
use windo_core::event::{Ime, WindowEvent};
use windo_core::text_input::text_input_client::{PendingUpdates, TextInputClientExt};
use windo_core::text_input::{
    TextInputClient, TextInputUpdate, apply_ime_event, ime_request_data, with_text_input,
};
use windo_core::window::WindowId;

use super::EventLoop;
use crate::seat::{SerialState, TextInputChange, ZwpTextInputV3Ext};
use crate::window::state::WindowState;
use crate::window::state::ime::{ChangeSource, DocumentChanges, DocumentState, OutOfStep};

impl EventLoop {
    /// Apply what an input method did to the window's document. Without one, the application gets
    /// [`WindowEvent::Ime`].
    pub(super) fn apply_text_input(
        &mut self,
        app: &mut dyn ApplicationHandler,
        window_id: WindowId,
        change: TextInputChange,
    ) {
        let Some(window) = self.window_state(window_id) else {
            return;
        };

        // What the application did before goes first, so that it isn't taken for a part of this
        // change. It may also be what makes this change obsolete.
        sync(app, window_id, &window);

        let target = window.lock().unwrap().document.target();
        if change.target.document != target.document {
            // It is for a document that is gone.
            return;
        }
        if target.document.is_none() {
            for event in change.events {
                app.window_event(&self.active_event_loop, window_id, WindowEvent::Ime(event));
            }
            return;
        }
        let serial = change
            .done
            .map_or(SerialState::UpToDate, |(text_input, serial)| text_input.check_serial(serial));
        if serial == SerialState::Ignored {
            return;
        }
        let deletes = change.events.iter().any(|e| matches!(e, Ime::DeleteSurrounding { .. }));
        if deletes && change.target.text != target.text {
            // It would delete other text than the input method meant.
            window.lock().unwrap().document.out_of_step = Some(OutOfStep::Restart);
            sync(app, window_id, &window);
            return;
        }

        // The window isn't locked while the document is in use: it reports its changes to it.
        let data = with_text_input(app, window_id, |client| {
            apply_events(client, &change.events, &*window);
            ime_request_data(client)
        });
        {
            let mut window = window.lock().unwrap();
            if window.document.updates.is_empty() && window.document.out_of_step.is_none() {
                window.update_document(
                    data,
                    DocumentChanges::default(),
                    ChangeSource::InputMethod { up_to_date: serial == SerialState::UpToDate },
                );
                return;
            }
        }
        // The document did more than it was asked for, or something else.
        sync(app, window_id, &window);
    }

    /// The window gained or lost focus, and with it perhaps the document in it. To be called
    /// before the application is told.
    pub(super) fn focus_changed(&mut self, app: &mut dyn ApplicationHandler, window_id: WindowId) {
        if let Some(window) = self.window_state(window_id) {
            // The input method won't end it in this document any more.
            with_text_input(app, window_id, |client| client.finish_composition());
            window.lock().unwrap().document.report(TextInputUpdate::Reset);
        }
    }

    /// Tell the input methods of every window what the application changed.
    pub(super) fn sync_text_inputs(&mut self, app: &mut dyn ApplicationHandler) {
        let windows: Vec<_> = self.with_state(|state| {
            state.windows.get_mut().iter().map(|(id, window)| (*id, window.clone())).collect()
        });
        for (window_id, window) in windows {
            sync(app, window_id, &window);
        }
    }

    fn window_state(&mut self, window_id: WindowId) -> Option<Arc<Mutex<WindowState>>> {
        self.with_state(|state| state.windows.get_mut().get(&window_id).cloned())
    }
}

/// Tell the input methods of the window what the application changed, if it changed anything.
fn sync(app: &mut dyn ApplicationHandler, window_id: WindowId, window: &Mutex<WindowState>) {
    let (updates, out_of_step, show_keyboard, composing) = {
        let document = &mut window.lock().unwrap().document;
        (
            document.updates.take(),
            document.out_of_step.take(),
            std::mem::take(&mut document.show_keyboard),
            document.composing,
        )
    };
    if updates.is_empty() && out_of_step.is_none() && !show_keyboard {
        return;
    }

    // The window isn't locked while the application is called: it may use the window.
    let document = with_text_input(app, window_id, |client| {
        (ime_request_data(client), client.composition().is_some())
    });
    let composition = document.as_ref().is_some_and(|(_, composition)| *composition);
    let changes = DocumentChanges {
        reset: updates.reset
            || out_of_step == Some(OutOfStep::Restart)
            || (composing && !composition),
        resend: out_of_step.is_some(),
        // This enables the text input anew, which would end the composition.
        show_keyboard: show_keyboard && !composition,
    };
    let mut window = window.lock().unwrap();
    if changes.reset {
        window.document.composing = false;
    }
    window.update_document(document.map(|(data, _)| data), changes, ChangeSource::Application);
}

/// Where a document reports to.
trait Reports {
    fn with<R>(&self, f: impl FnOnce(&mut DocumentState) -> R) -> R;
}

impl Reports for Mutex<WindowState> {
    fn with<R>(&self, f: impl FnOnce(&mut DocumentState) -> R) -> R {
        f(&mut self.lock().unwrap().document)
    }
}

/// Apply the events of one `done` event as a single edit.
///
/// What is left in the reports after it is what the document did beyond what it was asked for.
fn apply_events(client: &mut dyn TextInputClient, events: &[Ime], reports: &impl Reports) {
    let mut left = PendingUpdates::new();
    client.begin_batch();
    for (index, event) in events.iter().enumerate() {
        let before = reports.with(|document| document.updates.revision());
        let edit = match event {
            // The window loses focus too, and then what was composed is kept.
            Ime::Disabled => Some(client.finish_composition()),
            event => apply_ime_event(client, event),
        };
        let composes = matches!(event, Ime::Preedit(text, _) if !text.is_empty());
        let Some(edit) = edit else {
            continue;
        };
        let mut reported = reports.with(|document| document.updates.take());
        let as_asked = reported.acknowledge(&edit, client);
        left.append(reported);
        if as_asked {
            reports.with(|document| {
                document.own_revisions += document.updates.revision() - before;
                if !matches!(event, Ime::DeleteSurrounding { .. }) {
                    document.composing = composes;
                }
            });
            continue;
        }

        // The input method can't go on from what the document has instead. What it did next
        // builds on this edit, so leave that out.
        let restart = composes || index + 1 < events.len() || client.composition().is_some();
        client.finish_composition();
        reports.with(|document| {
            document.out_of_step =
                Some(if restart { OutOfStep::Restart } else { OutOfStep::Resend });
        });
        break;
    }
    client.end_batch();
    reports.with(|document| {
        left.append(document.updates.take());
        document.updates = left;
    });
}

#[cfg(test)]
mod tests {
    use windo_core::text_input::text_input_client::{Selection, SimpleDocument, UpdateSink};

    use super::*;

    impl Reports for Arc<Mutex<DocumentState>> {
        fn with<R>(&self, f: impl FnOnce(&mut DocumentState) -> R) -> R {
            f(&mut self.lock().unwrap())
        }
    }

    fn setup(text: &str) -> (SimpleDocument, Arc<Mutex<DocumentState>>) {
        let reports = Arc::new(Mutex::new(DocumentState::default()));
        reports.with(|document| document.updates.take());
        let mut document = SimpleDocument::new(text);
        let sink = reports.clone();
        document.set_update_sink(UpdateSink::new(move |u| sink.with(|d| d.report(u))));
        (document, reports)
    }

    fn preedit(text: &str) -> Ime {
        Ime::Preedit(text.to_owned(), Some((0, 0)))
    }

    #[test]
    fn a_change_replaces_the_composition() {
        let (mut document, reports) = setup("abcd");
        document.set_selection(Selection::caret(2));
        reports.with(|document| document.updates.take());
        let target = reports.with(|document| document.target());
        apply_events(&mut document, &[preedit("x")], &reports);
        assert_eq!(document.as_str(), "abxcd");

        let delete = Ime::DeleteSurrounding { before_bytes: 1, after_bytes: 1 };
        let events = [delete, Ime::Commit("日".to_owned()), preedit("本")];
        apply_events(&mut document, &events, &reports);
        assert_eq!(document.as_str(), "a日本d");
        assert_eq!(document.composition(), Some(4..7));
        assert_eq!(document.selection(), Selection::caret(4));
        reports.with(|state| {
            assert!(state.updates.is_empty() && state.out_of_step.is_none() && state.composing);
            assert_eq!(state.target(), target);
        });

        document.replace(0..1, "");
        assert_ne!(reports.with(|document| document.target()), target);
    }

    #[test]
    fn a_refused_change_restarts_the_input_method() {
        let (mut document, reports) = setup("ab");
        apply_events(&mut document, &[preedit("x")], &reports);
        document.traits.read_only = true;
        apply_events(&mut document, &[preedit("xy")], &reports);
        assert_eq!((document.as_str(), document.composition()), ("abx", None));
        assert_eq!(reports.with(|d| d.out_of_step.take()), Some(OutOfStep::Restart));

        apply_events(&mut document, &[Ime::Commit("y".to_owned())], &reports);
        assert_eq!(document.as_str(), "abx");
        assert_eq!(reports.with(|d| d.out_of_step.take()), Some(OutOfStep::Resend));
    }

    #[test]
    fn a_change_is_for_the_document_it_was_sent_for() {
        let document = |generation, active| {
            let mut state = DocumentState::default();
            state.active = active;
            for _ in 0..generation {
                state.report(TextInputUpdate::Reset);
            }
            state.target().document
        };
        assert_ne!(document(0, true), document(1, true));
        assert_ne!(document(0, false), document(0, true));
    }

    #[test]
    fn losing_focus_keeps_the_composed_text() {
        let (mut document, reports) = setup("");
        apply_events(&mut document, &[preedit("ni"), Ime::Disabled], &reports);
        assert_eq!((document.as_str(), document.composition()), ("ni", None));
    }
}
