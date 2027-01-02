//! Text input on the document returned by `ApplicationHandler::text_input`.
//!
//! The browser only edits text that it holds itself, so a copy of the document is given to an
//! [`EditContext`] on the canvas or, in browsers without one, to a hidden `<textarea>`. What the
//! browser does to the copy is applied to the document, and what the application reports about the
//! document is applied to the copy. The copy of a secret document only has the text being composed.
//!
//! [`EditContext`]: https://developer.mozilla.org/en-US/docs/Web/API/EditContext

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use js_sys::{Array, Reflect};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    CompositionEvent, CssStyleDeclaration, Document, DomRect, Event, EventTarget, FocusEvent,
    FocusOptions, HtmlCanvasElement, HtmlElement, HtmlTextAreaElement, InputEvent, KeyboardEvent,
};
use windo_core::application::ApplicationHandler;
use windo_core::keyboard::{Key, NamedKey};
use windo_core::text_input::text_input_client::{
    AutoCapitalize, Caret, Edit, EnterKeyType, PendingUpdates, Purpose, Rect, Selection,
    TextAction, TextInputClientExt, TextInputTraits,
};
use windo_core::text_input::{TextInputClient, TextInputUpdate, action_for_key, with_text_input};
use windo_core::window::WindowId;

use super::event;
use super::event_handle::EventListenerHandle;

/// The `keyCode` of a key press that the input method handles.
const KEY_CODE_PROCESS: u32 = 229;

/// The attributes set on the element that the browser sends text to.
const ATTRIBUTES: [&str; 6] =
    ["inputmode", "enterkeyhint", "autocapitalize", "autocorrect", "autocomplete", "spellcheck"];

/// Something the browser did to its copy of the document, or asks about it.
pub enum TextInputEvent {
    /// The contents or the selection of the `<textarea>` may have changed.
    TextAreaChanged,
    /// The `EditContext` replaced `range` with `text`. Offsets are in UTF-16 code units.
    TextUpdate {
        range: Range<u32>,
        text: String,
        selection: (u32, u32),
    },
    CompositionStart {
        text: String,
    },
    CompositionEnd,
    /// The on-screen keyboard's enter key was pressed.
    Enter,
    /// The `EditContext` needs the rectangles of the characters in a range.
    CharacterBounds(Range<u32>),
}

type Handler = Rc<dyn Fn(TextInputEvent)>;

pub struct TextInput {
    window: web_sys::Window,
    canvas: HtmlCanvasElement,
    /// `None` if the browser supports `EditContext`.
    text_area: Option<TextArea>,
    handler: RefCell<Option<Handler>>,
    reports: Reports,
    /// What the browser did while the application was busy.
    queued: RefCell<Vec<TextInputEvent>>,
    session: RefCell<Option<Session>>,
    /// The application asked to show (`true`) or hide the on-screen keyboard.
    keyboard: Cell<Option<bool>>,
    /// A finger is on the canvas. The on-screen keyboard only comes up if the element is focused
    /// once it is lifted.
    touching: Cell<bool>,
    /// The `<textarea>` is blurred only to end its composition.
    restarting: Cell<bool>,
    /// The `code` of each pressed key, and whether the press was reported to the application.
    keys: RefCell<Vec<(String, bool)>>,
}

struct TextArea {
    element: HtmlTextAreaElement,
    style: CssStyleDeclaration,
    /// How far the start of the composition is from the left edge, while there is one.
    composition_offset: Cell<Option<i32>>,
}

/// What was reported of the document.
struct Reports {
    /// What the browser has not been told yet.
    pending: RefCell<PendingUpdates>,
    /// The document was not edited as the browser edited its copy.
    out_of_step: Cell<bool>,
}

/// The state while the application has a document.
#[derive(Default)]
struct Session {
    /// The browser's copy of the document. The offsets below are in it.
    text: String,
    selection: Selection,
    /// The range the browser is composing. Empty until it has composed something.
    composition: Option<Range<usize>>,
    /// The document has text marked as being composed.
    marked: bool,
    traits: TextInputTraits,
    /// The [generation](PendingUpdates::generation) and the [revision](PendingUpdates::revision)
    /// of the document that the copy is of.
    version: (u64, u64),
    /// The text of the copy has to be compared to the document, whatever is reported.
    outdated: bool,
    keyboard_hidden: bool,
    edit_context: Option<EditContext>,
    _listeners: Vec<Listener>,
}

// These are `Fn` since ending a composition sends events from within the handling of others.
#[allow(dead_code)]
enum Listener {
    Event(EventListenerHandle<dyn Fn(Event)>),
    Input(EventListenerHandle<dyn Fn(InputEvent)>),
    Composition(EventListenerHandle<dyn Fn(CompositionEvent)>),
    TextUpdate(EventListenerHandle<dyn Fn(TextUpdateEvent)>),
    CharacterBounds(EventListenerHandle<dyn Fn(CharacterBoundsUpdateEvent)>),
}

/// Whether a key event is reported to the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyUse {
    /// The browser turns the key into an edit. Its default action must not be prevented.
    Text,
    /// The application turns the key into an edit, so the browser must not.
    Edit,
    Other,
}

impl TextInput {
    pub fn new(window: &web_sys::Window, document: &Document, canvas: &HtmlCanvasElement) -> Self {
        let supported = Reflect::has(window, &JsValue::from_str("EditContext")).unwrap_or(false);
        Self {
            window: window.clone(),
            canvas: canvas.clone(),
            text_area: (!supported).then(|| TextArea::new(document)),
            handler: RefCell::new(None),
            reports: Reports::new(),
            queued: RefCell::default(),
            session: RefCell::new(None),
            keyboard: Cell::new(None),
            touching: Cell::new(false),
            restarting: Cell::new(false),
            keys: RefCell::default(),
        }
    }

    pub fn set_handler(&self, handler: impl Fn(TextInputEvent) + 'static) {
        *self.handler.borrow_mut() = Some(Rc::new(handler));
    }

    /// The element that takes the place of the canvas as the focused element, if there is one.
    pub fn text_area(&self) -> Option<&HtmlTextAreaElement> {
        self.text_area.as_ref().map(|text_area| &text_area.element)
    }

    /// Whether the browser is only being made to end its composition.
    pub fn is_restarting(&self) -> bool {
        self.restarting.get()
    }

    pub fn is_active(&self) -> bool {
        // It is in use while it works with the document.
        self.session.try_borrow().map_or(true, |session| session.is_some())
    }

    /// Record a change to the document, for the next [`poll`](Self::poll).
    pub fn push_update(&self, update: TextInputUpdate) {
        if update == TextInputUpdate::Reset {
            // A request is for the document that had focus when it was made.
            self.keyboard.set(None);
        }
        self.reports.pending.borrow_mut().push(update);
    }

    /// Record a request to show or hide the on-screen keyboard, for the next
    /// [`poll`](Self::poll).
    pub fn set_keyboard_visible(&self, visible: bool) {
        self.keyboard.set(Some(visible));
    }

    pub fn set_touching(&self, touching: bool) {
        self.touching.set(touching);
    }

    /// Whether a focus event only moves the focus between the canvas and the `<textarea>`, so that
    /// the window's focus does not change.
    pub fn is_internal_focus_change(&self, event: &FocusEvent) -> bool {
        if self.restarting.get() {
            return true;
        }
        let Some(text_area) = self.text_area() else {
            return false;
        };
        event
            .related_target()
            .is_some_and(|related| is_same(&related, text_area) || is_same(&related, &self.canvas))
    }

    /// Focus the canvas, unless the `<textarea>` has focus in its place.
    pub fn focus_canvas(&self) {
        if !self.text_area().is_some_and(|text_area| is_active(text_area)) {
            let _ = self.canvas.focus();
        }
    }

    /// Record what the browser did, for the next [`handle_queued`](Self::handle_queued).
    pub fn queue(&self, event: TextInputEvent) {
        self.queued.borrow_mut().push(event);
    }

    /// Apply what the browser did to the application's document.
    pub fn handle_queued(&self, app: &mut dyn ApplicationHandler, id: WindowId) {
        if self.queued.borrow().is_empty() {
            return;
        }
        let events = self.queued.take();
        with_text_input(app, id, |client| {
            for event in events {
                self.handle(client, event);
            }
        });
    }

    /// The window gained or lost focus, and with it perhaps the document in it. To be called
    /// before the application is told.
    pub fn focus_changed(&self, app: &mut dyn ApplicationHandler, id: WindowId) {
        self.handle_queued(app, id);
        with_text_input(app, id, |client| self.reports.finish_composition(client));
        self.push_update(TextInputUpdate::Reset);
    }

    /// Bring the browser up to date with the application's document after a handler callback.
    pub fn poll(&self, app: &mut dyn ApplicationHandler, id: WindowId, has_focus: bool) {
        self.handle_queued(app, id);

        // The `<textarea>` can only be used while it is in the page.
        if self.text_area.is_some() && !self.canvas.is_connected() {
            if self.is_active() {
                self.stop();
                self.push_update(TextInputUpdate::Reset);
            }
            return;
        }

        let updates = self.reports.pending.borrow_mut().take();
        let outdated = self.session.borrow().as_ref().is_some_and(|session| session.outdated);
        if !updates.is_empty() || outdated || self.reports.out_of_step.get() {
            let active =
                with_text_input(app, id, |client| self.update(client, &updates)).unwrap_or(false);
            self.reports.out_of_step.set(false);
            if !active {
                self.stop();
            }
        }

        let mut session = self.session.borrow_mut();
        let Some(session) = session.as_mut() else {
            self.keyboard.set(None);
            return;
        };
        let element = self.element();
        if let Some(visible) = self.keyboard.get()
            && session.keyboard_hidden == visible
        {
            session.keyboard_hidden = !visible;
            set_traits(element, &session.traits, session.keyboard_hidden);
        }

        if !has_focus || self.touching.get() {
            return;
        }
        // Focusing an element that already has focus brings up the on-screen keyboard.
        let show = self.keyboard.take() == Some(true);
        if show || self.text_area().is_some_and(|text_area| !is_active(text_area)) {
            focus(element);
        }
    }

    /// Returns whether there is something for the browser to edit.
    fn update(&self, client: &mut dyn TextInputClient, updates: &PendingUpdates) -> bool {
        let traits = client.traits();
        if traits.read_only {
            self.reports.finish_composition(client);
            return false;
        }
        let mut session = self.session.borrow_mut();
        let started = session.is_none();
        if started {
            *session = self.start();
        }
        let Some(session) = session.as_mut() else {
            return false;
        };
        // The on-screen keyboard is shown along with a new document.
        if (started || updates.reset) && self.keyboard.get().is_none() {
            self.keyboard.set(Some(true));
        }
        if started || traits != session.traits {
            set_traits(self.element(), &traits, session.keyboard_hidden);
            session.outdated |= traits.is_secret() != session.traits.is_secret();
            session.traits = traits;
        }
        self.sync(client, session, updates);
        true
    }

    /// Stop text input, if it is on.
    pub fn stop(&self) {
        // The listeners are gone before the browser hears of it.
        let Some(session) = self.session.take() else {
            return;
        };
        drop(session);
        if let Some(text_area) = &self.text_area {
            if is_active(&text_area.element) {
                focus(&self.canvas);
            }
            text_area.element.remove();
        } else {
            set_edit_context(&self.canvas, None);
            for attribute in ATTRIBUTES {
                let _ = self.canvas.remove_attribute(attribute);
            }
        }
    }

    /// The window lost focus, and will not hear of the release of its keys.
    pub fn forget_keys(&self) {
        self.keys.borrow_mut().clear();
    }

    /// What a pressed key does. Keys that type text are left to the browser while there is a
    /// document.
    pub fn key_pressed(&self, event: &KeyboardEvent) -> KeyUse {
        let key_use = self.key_use(event);
        let code = event.code();
        let mut keys = self.keys.borrow_mut();
        // The input method may take over a key while it is held down.
        let held = keys.iter().any(|(pressed, reported)| *pressed == code && *reported);
        keys.retain(|(pressed, _)| *pressed != code);
        keys.push((code, held || key_use != KeyUse::Text));
        key_use
    }

    /// Whether the release of a key is reported, which it is if the press was.
    pub fn key_released(&self, event: &KeyboardEvent) -> KeyUse {
        let code = event.code();
        let mut keys = self.keys.borrow_mut();
        let pressed = keys.iter().position(|(pressed, _)| *pressed == code);
        let reported = match pressed.map(|index| keys.swap_remove(index)) {
            Some((_, reported)) => reported,
            // Firefox on Linux does not send the press of a key that the input method used.
            None => !self.receives(event),
        };
        if reported { KeyUse::Other } else { KeyUse::Text }
    }

    fn key_use(&self, event: &KeyboardEvent) -> KeyUse {
        if !self.receives(event) {
            return KeyUse::Other;
        }
        let composing =
            self.session.borrow().as_ref().is_some_and(|session| session.composition.is_some());
        if composing
            || event.is_composing()
            || event.key_code() == KEY_CODE_PROCESS
            || self.types_text(event)
        {
            return KeyUse::Text;
        }
        match action_for_key(&event::key(event), event::keyboard_modifiers(event)) {
            // The browser does not edit the text with these.
            Some(
                TextAction::InsertTab
                | TextAction::InsertBacktab
                | TextAction::Cancel
                | TextAction::Copy,
            )
            | None => KeyUse::Other,
            Some(_) => KeyUse::Edit,
        }
    }

    /// Whether the browser turns keys sent to the target of `event` into text.
    fn receives(&self, event: &KeyboardEvent) -> bool {
        self.is_active()
            && self.text_area().is_none_or(|text_area| {
                event.target().is_some_and(|target| is_same(&target, text_area))
            })
    }

    fn types_text(&self, event: &KeyboardEvent) -> bool {
        if !matches!(
            event::key(event),
            Key::Character(_) | Key::Dead(_) | Key::Named(NamedKey::Process)
        ) {
            return false;
        }
        if event.get_modifier_state("AltGraph") {
            return true;
        }
        // Option types special characters on macOS.
        !event.ctrl_key() && !event.meta_key() && (!event.alt_key() || self.is_apple())
    }

    fn is_apple(&self) -> bool {
        #[allow(clippy::disallowed_methods)]
        let platform = self.window.navigator().platform().unwrap_or_default();
        platform.starts_with("Mac") || platform.starts_with("iP")
    }

    fn handle(&self, client: &mut dyn TextInputClient, event: TextInputEvent) {
        let mut session = self.session.borrow_mut();
        let Some(session) = session.as_mut() else {
            return;
        };
        let reports = &self.reports;
        match event {
            TextInputEvent::TextAreaChanged => {
                let Some(text_area) = &self.text_area else {
                    return;
                };
                let (text, selection) = text_area.contents();
                session.apply(client, reports, text, selection);
            },
            TextInputEvent::TextUpdate { range, text: inserted, selection } => {
                let range = to_utf8(&session.text, range.start)..to_utf8(&session.text, range.end);
                let range = range.start.min(range.end)..range.end.max(range.start);
                let mut text = session.text.clone();
                text.replace_range(range.clone(), &inserted);
                let selection =
                    Selection::new(to_utf8(&text, selection.0), to_utf8(&text, selection.1));
                session.replace(client, reports, range, &inserted, text, selection);
            },
            TextInputEvent::CompositionStart { text } => session.start_composition(&text),
            TextInputEvent::CompositionEnd => {
                // Firefox sends this before the event for the last change.
                if let Some(text_area) = &self.text_area {
                    let (text, selection) = text_area.contents();
                    session.apply(client, reports, text, selection);
                }
                session.end_composition(client, reports);
            },
            TextInputEvent::Enter => {
                if session.version.0 != reports.version().0 {
                    return;
                }
                let traits = client.traits();
                if traits.multiline && traits.enter_key == EnterKeyType::Default {
                    if !client.perform_action(TextAction::InsertLineBreak) {
                        client.commit_text("\n");
                    }
                } else {
                    client.perform_action(TextAction::Submit(traits.enter_key));
                }
            },
            TextInputEvent::CharacterBounds(range) => {
                let Some(edit_context) = &session.edit_context else {
                    return;
                };
                if session.version != reports.version() {
                    return;
                }
                let copied = session.copied_range(client).start;
                let start = to_utf8(&session.text, range.start);
                let end = to_utf8(&session.text, range.end);
                let rects = Array::new();
                let mut last = Rect::default();
                for (offset, ch) in session.text[start..end.max(start)].char_indices() {
                    let offset = copied + start + offset;
                    last = client.rect_for_range(offset..offset + ch.len_utf8()).unwrap_or(last);
                    let rect = self.to_client_rect(last);
                    for _ in 0..ch.len_utf16() {
                        rects.push(&rect);
                    }
                }
                edit_context.update_character_bounds(range.start, &rects);
                return;
            },
        }
        self.update_bounds(client, session);
    }

    /// Apply the changes the application made to the browser's copy.
    fn sync(
        &self,
        client: &mut dyn TextInputClient,
        session: &mut Session,
        updates: &PendingUpdates,
    ) {
        if session.must_restart(client, &self.reports, updates) {
            session.end_composition(client, &self.reports);
            self.restart(session);
        } else if updates.reset || self.reports.out_of_step.get() {
            // What the input method enters next would replace it.
            self.reports.finish_composition(client);
        }

        let selection = session.copied_selection(client);
        let change = session.copied_text(client, updates).and_then(|text| {
            let (range, inserted) = difference(&session.text, &text, selection.focus)?;
            let inserted = text[inserted].to_owned();
            Some((range, inserted, text))
        });
        if let Some((range, inserted, text)) = change {
            let (start, end) =
                (to_utf16(&session.text, range.start), to_utf16(&session.text, range.end));
            if let Some(edit_context) = &session.edit_context {
                edit_context.update_text(start, end, &inserted);
            } else if let Some(text_area) = &self.text_area {
                let _ = text_area.element.set_range_text_with_start_and_end(&inserted, start, end);
            }
            session.text = text;
            // Changing the text may have moved the browser's selection.
            self.set_selection(session, selection);
        } else if selection != session.selection {
            self.set_selection(session, selection);
        }
        session.outdated = false;
        session.version = self.reports.version();
        self.update_bounds(client, session);
    }

    fn set_selection(&self, session: &mut Session, selection: Selection) {
        session.selection = selection;
        let start = to_utf16(&session.text, selection.start());
        let end = to_utf16(&session.text, selection.end());
        if let Some(edit_context) = &session.edit_context {
            edit_context.update_selection(start, end);
        } else if let Some(text_area) = &self.text_area {
            let direction = if selection.focus < selection.anchor { "backward" } else { "forward" };
            let _ = text_area.element.set_selection_range_with_direction(start, end, direction);
        }
    }

    /// Tell the browser where the text is, for the input method's windows.
    fn update_bounds(&self, client: &mut dyn TextInputClient, session: &Session) {
        let selection = client.selection();
        if let Some(edit_context) = &session.edit_context {
            let control = match client.bounds() {
                Some(bounds) => self.to_client_rect(bounds),
                None => self.canvas.get_bounding_client_rect(),
            };
            edit_context.update_control_bounds(&control);
            let rect = if selection.is_collapsed() {
                client.caret_rect(selection.focus_caret())
            } else {
                client.rect_for_range(selection.range())
            };
            if let Some(rect) = rect {
                edit_context.update_selection_bounds(&self.to_client_rect(rect));
            }
        } else if let Some(text_area) = &self.text_area {
            let composition = client.composition().filter(|_| session.marked);
            let start = composition.map_or(selection.start(), |range| range.start);
            let caret =
                if start == selection.focus { selection.focus_caret() } else { Caret::from(start) };
            if let Some(rect) = client.caret_rect(caret) {
                let canvas = self.canvas.get_bounding_client_rect();
                text_area.place(&self.to_client_rect(rect), &canvas, session.composition.is_some());
            }
        }
    }

    /// Convert from physical pixels on the canvas to CSS pixels in the viewport.
    fn to_client_rect(&self, rect: Rect) -> DomRect {
        let canvas = self.canvas.get_bounding_client_rect();
        let scale = super::scale_factor(&self.window);
        DomRect::new_with_x_and_y_and_width_and_height(
            canvas.x() + rect.x0 / scale,
            canvas.y() + rect.y0 / scale,
            rect.width() / scale,
            rect.height() / scale,
        )
        .expect("`DOMRect` is constructible")
    }

    /// The element that the browser sends text to.
    fn element(&self) -> &HtmlElement {
        match &self.text_area {
            Some(text_area) => &text_area.element,
            None => &self.canvas,
        }
    }

    /// Turn text input on, with an empty copy.
    fn start(&self) -> Option<Session> {
        let handler = self.handler.borrow().clone()?;
        let mut session = Session { outdated: true, ..Session::default() };
        if let Some(text_area) = &self.text_area {
            self.canvas.parent_node()?.insert_before(&text_area.element, None).ok()?;
            text_area.element.set_value("");
            session._listeners = text_area.listeners(&handler);
        } else {
            self.attach_edit_context(&mut session, &handler);
        }
        Some(session)
    }

    /// End the browser's composition and make it forget about it.
    fn restart(&self, session: &mut Session) {
        if let Some(text_area) = &self.text_area {
            // It is focused again once the document is up to date.
            self.restarting.set(true);
            let _ = text_area.element.blur();
            self.restarting.set(false);
            // This may have changed the text.
            text_area.element.set_value(&session.text);
        } else if let Some(handler) = self.handler.borrow().as_ref() {
            self.attach_edit_context(session, handler);
            if let Some(edit_context) = &session.edit_context {
                edit_context.update_text(0, 0, &session.text);
            }
        }
        self.set_selection(session, session.selection);
    }

    fn attach_edit_context(&self, session: &mut Session, handler: &Handler) {
        // The listeners go first, so that they don't hear of the end of a composition.
        session._listeners.clear();
        set_edit_context(&self.canvas, None);
        let edit_context = EditContext::new();
        session._listeners = edit_context.listeners(&self.canvas, handler);
        set_edit_context(&self.canvas, Some(&edit_context));
        session.edit_context = Some(edit_context);
    }
}

impl Reports {
    fn new() -> Self {
        let this = Self { pending: RefCell::default(), out_of_step: Cell::new(false) };
        // Whether there is a document is not known yet.
        this.pending.borrow_mut().push(TextInputUpdate::Reset);
        this
    }

    fn version(&self) -> (u64, u64) {
        let pending = self.pending.borrow();
        (pending.generation(), pending.revision())
    }

    /// Make an edit that the browser made to its copy. Anything else that the document did with it
    /// is left in `pending`.
    fn edit(
        &self,
        client: &mut dyn TextInputClient,
        edit: impl FnOnce(&mut dyn TextInputClient) -> Edit,
    ) {
        // Keep what the application reported apart from what the document reports of this edit.
        let mut updates = self.pending.borrow_mut().take();
        let asked = edit(client);
        let mut reported = self.pending.borrow_mut().take();
        if !reported.acknowledge(&asked, client) {
            self.out_of_step.set(true);
        }
        updates.append(reported);
        *self.pending.borrow_mut() = updates;
    }

    fn finish_composition(&self, client: &mut dyn TextInputClient) {
        if client.composition().is_some() {
            self.edit(client, |client| client.finish_composition());
        }
    }
}

impl Session {
    /// The part of the document that the browser has, or should have, a copy of.
    fn copied_range(&self, client: &dyn TextInputClient) -> Range<usize> {
        if !self.traits.is_secret() {
            return 0..client.len();
        }
        let start = client.selection().start();
        client.composition().filter(|_| self.marked).unwrap_or(start..start)
    }

    /// The text that the copy should have, if it can be different from what it has.
    fn copied_text(
        &self,
        client: &dyn TextInputClient,
        updates: &PendingUpdates,
    ) -> Option<String> {
        let changed = updates.reset || updates.text.is_some() || self.outdated;
        (changed || self.traits.is_secret()).then(|| {
            // A `<textarea>` turns these into line feeds, which could change the length.
            client.text(self.copied_range(client)).replace('\r', " ")
        })
    }

    /// The selection that the copy should have.
    fn copied_selection(&self, client: &dyn TextInputClient) -> Selection {
        let copied = self.copied_range(client);
        let offset = |offset: usize| offset.clamp(copied.start, copied.end) - copied.start;
        let selection = client.selection();
        Selection::new(offset(selection.anchor), offset(selection.focus))
    }

    /// Whether the document is not as the browser left it in the middle of a composition, which
    /// the input method can't deal with.
    fn must_restart(
        &self,
        client: &dyn TextInputClient,
        reports: &Reports,
        updates: &PendingUpdates,
    ) -> bool {
        let Some(composition) = &self.composition else {
            return false;
        };
        let copied = self.copied_range(client);
        let selection = client.selection().range();
        let marked = client.composition();
        updates.reset
            || reports.out_of_step.get()
            || self.outdated
            || (self.marked
                && marked != Some(composition.start + copied.start..composition.end + copied.start))
            || self.copied_selection(client) != self.selection
            || (self.marked && (selection.start < copied.start || selection.end > copied.end))
            || self.copied_text(client, updates).is_some_and(|text| text != self.text)
    }

    fn start_composition(&mut self, text: &str) {
        let selection = self.selection.range();
        // On-screen keyboards also compose text that is already in the document.
        let existing = selection.end.checked_sub(text.len()).map(|start| start..selection.end);
        let range = existing
            .filter(|range| self.text.get(range.clone()) == Some(text))
            .filter(|range| !range.is_empty())
            .unwrap_or(selection);
        self.composition = Some(range);
    }

    fn end_composition(&mut self, client: &mut dyn TextInputClient, reports: &Reports) {
        self.composition = None;
        // The copy of a secret does not keep the text.
        self.outdated |= self.traits.is_secret();
        if std::mem::take(&mut self.marked) {
            reports.finish_composition(client);
        }
    }

    /// The browser's copy now has this text and selection.
    fn apply(
        &mut self,
        client: &mut dyn TextInputClient,
        reports: &Reports,
        text: String,
        selection: Selection,
    ) {
        if let Some((range, inserted)) = difference(&self.text, &text, selection.focus) {
            let inserted = text[inserted].to_owned();
            self.replace(client, reports, range, &inserted, text, selection);
        } else if selection != self.selection {
            self.selection = selection;
            if self.version != reports.version() {
                self.outdated = true;
                return;
            }
            if self.traits.is_secret() && !self.marked {
                return;
            }
            let start = self.copied_range(client).start;
            client.set_selection_offsets(start + selection.anchor, start + selection.focus);
        }
    }

    /// The browser replaced `range` of its copy with `inserted`, which resulted in `text`.
    fn replace(
        &mut self,
        client: &mut dyn TextInputClient,
        reports: &Reports,
        range: Range<usize>,
        inserted: &str,
        text: String,
        selection: Selection,
    ) {
        let current = self.composition.clone().unwrap_or_else(|| self.selection.range());
        let composing = self.composition.is_some();
        // While composing, the composition includes everything that the browser changes.
        let target = if composing {
            current.start.min(range.start)..current.end.max(range.end)
        } else {
            range.clone()
        };
        let new = target.start..target.end - range.len() + inserted.len();
        let entered = text[new.clone()].to_owned();
        self.text = text;
        self.selection = selection;
        if composing {
            self.composition = Some(new.clone());
        }

        let (generation, revision) = reports.version();
        let same_text = self.version.1 == revision;
        // The browser did not see the last changes. Offsets mean nothing in the document, but
        // what is entered at the caret still can be.
        if self.version.0 != generation || (!same_text && target != current) {
            tracing::debug!("dropping an edit of a document that has changed");
            reports.out_of_step.set(true);
            self.outdated = true;
            return;
        }
        let secret = self.traits.is_secret();
        self.marked = composing && !new.is_empty();
        let composition = self.marked.then(|| new.clone());
        reports.edit(client, |client| {
            if same_text && !secret {
                client.edit(target, &entered, selection, composition)
            } else if composing {
                let offset = |offset: usize| offset.clamp(new.start, new.end) - new.start;
                let cursor = offset(selection.anchor)..offset(selection.focus);
                client.set_composing_text(&entered, Some(cursor))
            } else {
                client.commit_text(&entered)
            }
        });
        if same_text {
            self.version = reports.version();
        }
        self.outdated |= !same_text || (secret && !composing) || reports.out_of_step.get();
    }
}

impl TextArea {
    fn new(document: &Document) -> Self {
        let element: HtmlTextAreaElement = document
            .create_element("textarea")
            .expect("Failed to create `textarea` element")
            .unchecked_into();
        for (attribute, value) in [("aria-hidden", "true"), ("tabindex", "-1"), ("wrap", "off")] {
            let _ = element.set_attribute(attribute, value);
        }

        #[allow(clippy::disallowed_methods)]
        let style = element.style();
        for (property, value) in [
            ("position", "fixed"),
            ("left", "0"),
            ("top", "0"),
            ("width", "1px"),
            ("height", "1em"),
            ("min-width", "0"),
            ("min-height", "0"),
            ("margin", "0"),
            ("padding", "0"),
            ("border", "0"),
            ("outline", "none"),
            ("resize", "none"),
            ("overflow", "hidden"),
            ("white-space", "pre"),
            ("opacity", "0"),
            ("caret-color", "transparent"),
            ("pointer-events", "none"),
        ] {
            let _ = style.set_property(property, value);
        }
        Self { element, style, composition_offset: Cell::new(None) }
    }

    fn contents(&self) -> (String, Selection) {
        let text = self.element.value();
        let offset = |offset: Result<Option<u32>, JsValue>| {
            offset.ok().flatten().map_or(text.len(), |offset| to_utf8(&text, offset))
        };
        let start = offset(self.element.selection_start());
        let end = offset(self.element.selection_end());
        let backward =
            self.element.selection_direction().ok().flatten().as_deref() == Some("backward");
        let selection =
            if backward { Selection::new(end, start) } else { Selection::new(start, end) };
        (text, selection)
    }

    /// Move to `rect`, or to the closest place inside of `canvas`.
    ///
    /// The browser scrolls the caret into view, so the text at `rect` is the text at the caret.
    /// During a composition it must stay the start of the composition, for the input method's
    /// windows, so the `<textarea>` is made wide enough to not have to scroll.
    fn place(&self, rect: &DomRect, canvas: &DomRect, composing: bool) {
        if !composing {
            if self.composition_offset.take().is_some() {
                let _ = self.style.set_property("width", "1px");
            }
        } else if self.composition_offset.get().is_none() {
            let scrolled = self.element.scroll_left();
            let width = f64::from(scrolled) + canvas.width();
            let _ = self.style.set_property("width", &format!("{width}px"));
            self.composition_offset.set(Some(scrolled - self.element.scroll_left()));
        }
        let offset = f64::from(self.composition_offset.get().unwrap_or(0));
        let height = rect.height().max(1.);
        let left = rect.x().min(canvas.right() - 1.).max(canvas.left());
        let top = rect.y().min(canvas.bottom() - height).max(canvas.top());
        for (property, value) in [
            ("left", left - offset),
            ("top", top),
            ("height", height),
            ("line-height", height),
            // Safari on iOS zooms in on fields with smaller text.
            ("font-size", height.max(16.)),
        ] {
            let _ = self.style.set_property(property, &format!("{value}px"));
        }
    }

    fn listeners(&self, handler: &Handler) -> Vec<Listener> {
        let element = &self.element;
        let changed = || {
            let handler = handler.clone();
            Closure::new(move |_: Event| handler(TextInputEvent::TextAreaChanged))
        };
        let mut listeners = vec![
            Listener::Event(EventListenerHandle::new(element.clone(), "input", changed())),
            Listener::Input(enter_listener(element.clone(), handler)),
        ];
        listeners.extend(composition_listeners(element.clone(), handler));
        if let Some(document) = element.owner_document() {
            listeners.push(Listener::Event(EventListenerHandle::new(
                document,
                "selectionchange",
                changed(),
            )));
        }
        listeners
    }
}

impl EditContext {
    fn listeners(&self, canvas: &HtmlCanvasElement, handler: &Handler) -> Vec<Listener> {
        let target: &EventTarget = self;
        let text_update = {
            let handler = handler.clone();
            Closure::new(move |event: TextUpdateEvent| {
                handler(TextInputEvent::TextUpdate {
                    range: event.update_range_start()..event.update_range_end(),
                    text: event.text(),
                    selection: (event.selection_start(), event.selection_end()),
                })
            })
        };
        let character_bounds = {
            let handler = handler.clone();
            Closure::new(move |event: CharacterBoundsUpdateEvent| {
                handler(TextInputEvent::CharacterBounds(event.range_start()..event.range_end()))
            })
        };
        let mut listeners = vec![
            Listener::TextUpdate(EventListenerHandle::new(
                target.clone(),
                "textupdate",
                text_update,
            )),
            Listener::CharacterBounds(EventListenerHandle::new(
                target.clone(),
                "characterboundsupdate",
                character_bounds,
            )),
            Listener::Input(enter_listener(canvas.clone(), handler)),
        ];
        listeners.extend(composition_listeners(target.clone(), handler));
        listeners
    }
}

fn composition_listeners(target: impl Into<EventTarget>, handler: &Handler) -> [Listener; 2] {
    let target = target.into();
    let start = {
        let handler = handler.clone();
        Closure::new(move |event: CompositionEvent| {
            handler(TextInputEvent::CompositionStart { text: event.data().unwrap_or_default() })
        })
    };
    let end = {
        let handler = handler.clone();
        Closure::new(move |_: CompositionEvent| handler(TextInputEvent::CompositionEnd))
    };
    [
        Listener::Composition(EventListenerHandle::new(target.clone(), "compositionstart", start)),
        Listener::Composition(EventListenerHandle::new(target, "compositionend", end)),
    ]
}

/// The enter key of a hardware keyboard is reported as a key press, which prevents this event.
fn enter_listener(
    target: impl Into<EventTarget>,
    handler: &Handler,
) -> EventListenerHandle<dyn Fn(InputEvent)> {
    let handler = handler.clone();
    EventListenerHandle::new(
        target,
        "beforeinput",
        Closure::new(move |event: InputEvent| {
            if !event.is_composing()
                && matches!(event.input_type().as_str(), "insertLineBreak" | "insertParagraph")
            {
                event.prevent_default();
                handler(TextInputEvent::Enter);
            }
        }),
    )
}

fn set_traits(element: &HtmlElement, traits: &TextInputTraits, keyboard_hidden: bool) {
    let secret = traits.is_secret();
    let input_mode = match traits.purpose {
        _ if keyboard_hidden => "none",
        Purpose::Pin => "numeric",
        Purpose::Number => "decimal",
        Purpose::Phone => "tel",
        Purpose::Url => "url",
        Purpose::Email => "email",
        Purpose::Search => "search",
        _ => "text",
    };
    let enter_key = match traits.enter_key {
        EnterKeyType::Done => Some("done"),
        EnterKeyType::Go => Some("go"),
        EnterKeyType::Next => Some("next"),
        EnterKeyType::Previous => Some("previous"),
        EnterKeyType::Search => Some("search"),
        EnterKeyType::Send => Some("send"),
        _ if traits.multiline => None,
        _ => Some("done"),
    };
    let auto_capitalize = match traits.auto_capitalize {
        _ if secret => "none",
        AutoCapitalize::None => "none",
        AutoCapitalize::Words => "words",
        AutoCapitalize::Characters => "characters",
        _ => "sentences",
    };
    let values = [
        Some(input_mode),
        enter_key,
        Some(auto_capitalize),
        Some(if traits.auto_correct && !secret { "on" } else { "off" }),
        Some(if traits.suggestions && !secret { "on" } else { "off" }),
        Some(if traits.spell_check && !secret { "true" } else { "false" }),
    ];
    for (attribute, value) in ATTRIBUTES.into_iter().zip(values) {
        let _ = match value {
            Some(value) => element.set_attribute(attribute, value),
            None => element.remove_attribute(attribute),
        };
    }
}

fn focus(element: &HtmlElement) {
    let options = FocusOptions::new();
    options.set_prevent_scroll(true);
    let _ = element.focus_with_options(&options);
}

fn is_same(a: &JsValue, b: &JsValue) -> bool {
    a == b
}

/// Whether the element has focus in its page, which may not have focus itself.
fn is_active(element: &HtmlElement) -> bool {
    // The root is a shadow root if the canvas is in one.
    Reflect::get(&element.get_root_node(), &JsValue::from_str("activeElement"))
        .is_ok_and(|active| is_same(&active, element))
}

fn set_edit_context(canvas: &HtmlCanvasElement, edit_context: Option<&EditContext>) {
    canvas.unchecked_ref::<EditContextElement>().set_edit_context(edit_context);
}

/// The smallest replacement that turns `old` into `new`: the range in `old` and the range in `new`.
///
/// Typing `a` after `a` could have inserted either of the two, so the change is taken to end at
/// `caret`, an offset in `new`, if possible.
fn difference(old: &str, new: &str, caret: usize) -> Option<(Range<usize>, Range<usize>)> {
    if old == new {
        return None;
    }
    let after = new.get(caret..).unwrap_or(new);
    let suffix: usize = (old.chars().rev().zip(after.chars().rev()))
        .take_while(|(old, new)| old == new)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
    let prefix: usize = (old[..old_end].chars().zip(new[..new_end].chars()))
        .take_while(|(old, new)| old == new)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    // What precedes the caret can be equal too, if the change was made elsewhere.
    let suffix: usize = (old[prefix..old_end].chars().rev())
        .zip(new[prefix..new_end].chars().rev())
        .take_while(|(old, new)| old == new)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    Some((prefix..old_end - suffix, prefix..new_end - suffix))
}

fn to_utf16(text: &str, offset: usize) -> u32 {
    text.char_indices()
        .take_while(|(index, _)| *index < offset)
        .map(|(_, ch)| ch.len_utf16() as u32)
        .sum()
}

/// An offset inside of a surrogate pair is rounded down.
fn to_utf8(text: &str, offset: u32) -> usize {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        units += ch.len_utf16() as u32;
        if units > offset {
            return index;
        }
    }
    text.len()
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(extends = EventTarget)]
    type EditContext;

    #[wasm_bindgen(constructor)]
    fn new() -> EditContext;

    #[wasm_bindgen(method, js_name = updateText)]
    fn update_text(this: &EditContext, start: u32, end: u32, text: &str);

    #[wasm_bindgen(method, js_name = updateSelection)]
    fn update_selection(this: &EditContext, start: u32, end: u32);

    #[wasm_bindgen(method, js_name = updateControlBounds)]
    fn update_control_bounds(this: &EditContext, bounds: &DomRect);

    #[wasm_bindgen(method, js_name = updateSelectionBounds)]
    fn update_selection_bounds(this: &EditContext, bounds: &DomRect);

    #[wasm_bindgen(method, js_name = updateCharacterBounds)]
    fn update_character_bounds(this: &EditContext, start: u32, bounds: &Array);

    type EditContextElement;

    #[wasm_bindgen(method, setter, js_name = editContext)]
    fn set_edit_context(this: &EditContextElement, edit_context: Option<&EditContext>);

    #[wasm_bindgen(extends = Event)]
    type TextUpdateEvent;

    #[wasm_bindgen(method, getter, js_name = updateRangeStart)]
    fn update_range_start(this: &TextUpdateEvent) -> u32;

    #[wasm_bindgen(method, getter, js_name = updateRangeEnd)]
    fn update_range_end(this: &TextUpdateEvent) -> u32;

    #[wasm_bindgen(method, getter)]
    fn text(this: &TextUpdateEvent) -> String;

    #[wasm_bindgen(method, getter, js_name = selectionStart)]
    fn selection_start(this: &TextUpdateEvent) -> u32;

    #[wasm_bindgen(method, getter, js_name = selectionEnd)]
    fn selection_end(this: &TextUpdateEvent) -> u32;

    #[wasm_bindgen(extends = Event)]
    type CharacterBoundsUpdateEvent;

    #[wasm_bindgen(method, getter, js_name = rangeStart)]
    fn range_start(this: &CharacterBoundsUpdateEvent) -> u32;

    #[wasm_bindgen(method, getter, js_name = rangeEnd)]
    fn range_end(this: &CharacterBoundsUpdateEvent) -> u32;
}

#[cfg(test)]
mod tests {
    use windo_core::text_input::UpdateSink;
    use windo_core::text_input::text_input_client::SimpleDocument;

    use super::*;

    fn changed(old: &str, new: &str, caret: usize) -> Option<(Range<usize>, String)> {
        difference(old, new, caret).map(|(range, inserted)| (range, new[inserted].to_owned()))
    }

    #[test]
    fn difference_ends_at_the_caret() {
        assert_eq!(changed("aaa", "aaa", 1), None);
        assert_eq!(changed("aaa", "aaaa", 1), Some((0..0, "a".into())));
        assert_eq!(changed("aaa", "aaaa", 4), Some((3..3, "a".into())));
        assert_eq!(changed("aaa", "aa", 1), Some((1..2, "".into())));
        assert_eq!(changed("xé日", "xè日", 3), Some((1..3, "è".into())));
        // A change that is not at the caret.
        assert_eq!(changed("abc", "xbc", 3), Some((0..1, "x".into())));
    }

    #[test]
    fn utf16_offsets() {
        let text = "a😀é";
        for (utf8, utf16) in [(0, 0), (1, 1), (5, 3), (7, 4)] {
            assert_eq!(to_utf16(text, utf8), utf16);
            assert_eq!(to_utf8(text, utf16), utf8);
        }
        assert_eq!(to_utf8(text, 2), 1);
        assert_eq!(to_utf8(text, 100), 7);
    }

    /// A document and the browser's copy of it, as they are after [`TextInput::sync`].
    fn setup(text: &str, caret: usize, purpose: Purpose) -> (SimpleDocument, Session, Rc<Reports>) {
        // `UpdateSink` wants a function that can be sent to other threads.
        struct Local(Rc<Reports>);
        unsafe impl Send for Local {}
        unsafe impl Sync for Local {}
        impl Local {
            fn push(&self, update: TextInputUpdate) {
                self.0.pending.borrow_mut().push(update);
            }
        }

        let reports = Rc::new(Reports::new());
        let mut client = SimpleDocument::new(text);
        client.traits.purpose = purpose;
        client.set_selection(Selection::caret(caret));
        let sink = Local(reports.clone());
        client.set_update_sink(UpdateSink::new(move |update| sink.push(update)));
        let mut session = Session { traits: client.traits(), ..Session::default() };
        sync(&client, &mut session, &reports);
        (client, session, reports)
    }

    fn sync(client: &SimpleDocument, session: &mut Session, reports: &Reports) {
        session.outdated = true;
        let updates = reports.pending.borrow_mut().take();
        let selection = session.copied_selection(client);
        session.text = session.copied_text(client, &updates).unwrap();
        session.selection = selection;
        session.outdated = false;
        session.version = reports.version();
        reports.out_of_step.set(false);
    }

    fn must_restart(client: &SimpleDocument, session: &Session, reports: &Reports) -> bool {
        session.must_restart(client, reports, &reports.pending.borrow())
    }

    #[test]
    fn composition_is_marked_and_finished() {
        let (mut client, mut session, reports) = setup("ab", 1, Purpose::Normal);
        session.start_composition("");
        session.apply(&mut client, &reports, "aにb".into(), Selection::caret(4));
        assert_eq!(client.composition(), Some(1..4));
        session.apply(&mut client, &reports, "aにほb".into(), Selection::caret(7));
        assert_eq!(client.composition(), Some(1..7));
        assert_eq!(client.selection(), Selection::caret(7));
        assert!(!must_restart(&client, &session, &reports));
        session.apply(&mut client, &reports, "a日本b".into(), Selection::caret(7));
        session.end_composition(&mut client, &reports);
        assert_eq!(client.as_str(), "a日本b");
        assert_eq!(client.composition(), None);
        session.apply(&mut client, &reports, "a日b".into(), Selection::caret(4));
        assert_eq!(client.as_str(), "a日b");
        assert_eq!(client.selection(), Selection::caret(4));
        // All of it was done as the browser did it.
        assert!(reports.pending.borrow().is_empty() && !reports.out_of_step.get());
    }

    #[test]
    fn refused_edits_restart_the_input_method() {
        let (mut client, mut session, reports) = setup("ab", 1, Purpose::Normal);
        session.start_composition("");
        session.apply(&mut client, &reports, "aにb".into(), Selection::caret(4));
        client.traits.read_only = true;
        session.apply(&mut client, &reports, "aにほb".into(), Selection::caret(7));
        assert_eq!(client.as_str(), "aにb");
        assert!(reports.out_of_step.get() && must_restart(&client, &session, &reports));

        let (mut client, mut session, reports) = setup("ab", 1, Purpose::Normal);
        client.traits.read_only = true;
        session.apply(&mut client, &reports, "axb".into(), Selection::caret(2));
        // The copy has to lose the text again.
        assert!(session.outdated && !must_restart(&client, &session, &reports));
    }

    #[test]
    fn changes_by_the_application_end_a_composition() {
        let changes: [fn(&mut SimpleDocument); 3] = [
            |client| _ = client.replace(0..0, "x"),
            |client| _ = client.finish_composition(),
            |client| client.set_selection(Selection::caret(0)),
        ];
        for change in changes {
            let (mut client, mut session, reports) = setup("ab", 1, Purpose::Normal);
            session.start_composition("");
            session.apply(&mut client, &reports, "aにb".into(), Selection::caret(4));
            assert!(!must_restart(&client, &session, &reports));
            change(&mut client);
            assert!(must_restart(&client, &session, &reports));
        }
    }

    #[test]
    fn edits_of_a_document_that_has_changed() {
        let (mut client, mut session, reports) = setup("ab", 1, Purpose::Normal);
        client.replace(0..0, "xyz");
        // At the caret, wherever that is now.
        session.apply(&mut client, &reports, "a1b".into(), Selection::caret(2));
        assert_eq!(client.as_str(), "xyza1b");
        // Elsewhere.
        session.apply(&mut client, &reports, "a1".into(), Selection::caret(2));
        assert_eq!(client.as_str(), "xyza1b");
        assert!(reports.out_of_step.get());

        sync(&client, &mut session, &reports);
        reports.pending.borrow_mut().push(TextInputUpdate::Reset);
        session.apply(&mut client, &reports, "xyza12b".into(), Selection::caret(6));
        assert_eq!(client.as_str(), "xyza1b");
        assert!(reports.out_of_step.get());
    }

    #[test]
    fn secrets_are_not_copied() {
        let (mut client, mut session, reports) = setup("pass", 2, Purpose::Password);
        assert_eq!(session.text, "");
        session.apply(&mut client, &reports, "x".into(), Selection::caret(1));
        assert_eq!(client.as_str(), "paxss");
        assert!(session.outdated);
        sync(&client, &mut session, &reports);
        assert_eq!((session.text.as_str(), session.selection), ("", Selection::caret(0)));

        client.set_selection(Selection::new(1, 3));
        sync(&client, &mut session, &reports);
        session.start_composition("");
        session.apply(&mut client, &reports, "に".into(), Selection::caret(3));
        session.apply(&mut client, &reports, "にほ".into(), Selection::caret(3));
        assert_eq!((client.as_str(), client.composition()), ("pにほss", Some(1..7)));
        assert_eq!(client.selection(), Selection::caret(4));
        assert!(!must_restart(&client, &session, &reports));
        session.end_composition(&mut client, &reports);
        sync(&client, &mut session, &reports);
        assert_eq!((client.as_str(), session.text.as_str()), ("pにほss", ""));
    }
}
