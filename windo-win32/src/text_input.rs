//! Text input through the handler's [`TextInputClient`] document, on `CoreTextEditContext`.
//!
//! `Windows.UI.Text.Core` is the WinRT face of the Text Services Framework: the system reads
//! and edits a document that the application owns, through events raised on the thread that
//! created the context. It needs no `CoreWindow`: a context created on a thread with a plain
//! Win32 message loop serves whichever of the thread's windows has keyboard focus, which is
//! what [`CoreTextEditContext::NotifyFocusEnter`] and `NotifyFocusLeave` are called for.
//!
//! A window has a context for as long as it has keyboard focus and the handler has a document for
//! it. A context can't be told to forget what it knows, so it is replaced when the document is
//! another one, or is not what the input method takes it for. Windows without a document keep
//! windo's IMM32 path and `WindowEvent::Ime`.
//!
//! Keys that the input method does not consume are not part of this: they arrive as
//! `WindowEvent::KeyboardInput`, the application edits its document, and the system is told
//! through `windo_core::window::Window::text_input_changed`.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windo_core::application::ApplicationHandler;
use windo_core::text_input::text_input_client::{
    self, Edit, PendingUpdates, Purpose, Selection, TextChange, TextInputClientExt,
    TextInputTraits, Utf16Anchor,
};
use windo_core::text_input::{TextInputClient, TextInputUpdate, with_text_input};
use windo_core::window::WindowId;
use windows::Foundation::{Rect, TypedEventHandler};
use windows::UI::Text::Core::{
    CoreTextEditContext, CoreTextFormatUpdatingEventArgs, CoreTextInputPaneDisplayPolicy,
    CoreTextInputScope, CoreTextLayoutRequestedEventArgs, CoreTextRange,
    CoreTextSelectionRequestedEventArgs, CoreTextSelectionUpdatingEventArgs,
    CoreTextSelectionUpdatingResult, CoreTextServicesManager, CoreTextTextRequestedEventArgs,
    CoreTextTextUpdatingEventArgs, CoreTextTextUpdatingResult,
};
use windows::core::{HSTRING, Ref, Result};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;

use crate::event_loop::runner::EventLoopRunner;

/// What `Window::text_input_changed` recorded. Shared with the window, which can be used from any
/// thread.
#[derive(Clone, Debug, Default)]
pub(crate) struct Reports(Arc<Mutex<State>>);

#[derive(Debug, Default)]
struct State {
    /// What the system has not been told yet.
    pending: PendingUpdates,
    anchor: Utf16Anchor,
    /// The handler had a document for the window when last asked.
    active: bool,
}

impl Reports {
    fn new() -> Self {
        let this = Self::default();
        // Whether there is a document is not known yet.
        this.push(TextInputUpdate::Reset);
        this
    }

    /// `windo_core::window::Window::text_input_changed`.
    pub(crate) fn push(&self, update: TextInputUpdate) {
        self.with(|state| {
            state.anchor.update(&update);
            state.pending.push(update);
        });
    }

    pub(crate) fn is_active(&self) -> bool {
        self.with(|state| state.active)
    }

    fn with<R>(&self, callback: impl FnOnce(&mut State) -> R) -> R {
        callback(&mut self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    fn take(&self) -> PendingUpdates {
        self.with(|state| state.pending.take())
    }

    fn generation(&self) -> u64 {
        self.with(|state| state.pending.generation())
    }

    fn revision(&self) -> u64 {
        self.with(|state| state.pending.revision())
    }

    /// Run `change`, which changes the document for the input method, and drop the reports that
    /// `account` finds to be of just that. Returns what `account` does.
    fn own<R>(
        &self,
        client: &mut dyn TextInputClient,
        change: impl FnOnce(&mut dyn TextInputClient) -> R,
        account: impl FnOnce(&mut PendingUpdates, R, &dyn TextInputClient) -> bool,
    ) -> bool {
        // Keep what the application reported apart from what the document reports of this.
        let mut updates = self.take();
        let asked = change(client);
        let mut reported = self.take();
        let as_asked = account(&mut reported, asked, client);
        updates.append(reported);
        self.with(|state| {
            updates.append(state.pending.take());
            state.pending = updates;
        });
        as_asked
    }

    /// Make an edit of the input method. Returns whether the document did just that.
    fn edit(
        &self,
        client: &mut dyn TextInputClient,
        edit: impl FnOnce(&mut dyn TextInputClient) -> Edit,
    ) -> bool {
        self.own(client, edit, |reported, asked, client| reported.acknowledge(&asked, client))
    }

    fn finish_composition(&self, client: &mut dyn TextInputClient) {
        self.edit(client, |client| client.finish_composition());
    }

    fn select(&self, client: &mut dyn TextInputClient, range: Range<usize>) -> bool {
        // The input method does not know the direction, so leave it alone if it can be.
        if client.selection().range() == range {
            return true;
        }
        self.own(
            client,
            |client| client.set_selection_offsets(range.start, range.end),
            |reported, (), client| {
                let done = client.selection().range() == range;
                reported.selection = !done;
                done
            },
        )
    }

    fn mark(&self, client: &mut dyn TextInputClient, range: Range<usize>) -> bool {
        self.own(
            client,
            |client| client.set_composition(Some(range.clone())),
            |reported, (), client| {
                let done = client.composition().as_ref() == Some(&range);
                reported.composition = !done;
                done
            },
        )
    }

    fn to_utf16(&self, client: &dyn TextInputClient, offset: usize) -> usize {
        self.convert(|anchor| anchor.to_utf16(client, offset))
    }

    fn to_utf8(&self, client: &dyn TextInputClient, offset: usize) -> usize {
        self.convert(|anchor| anchor.to_utf8(client, offset))
    }

    /// `convert` runs unlocked, since it calls the document.
    fn convert(&self, convert: impl FnOnce(&mut Utf16Anchor) -> usize) -> usize {
        let (mut anchor, revision) = self.with(|state| (state.anchor, state.pending.revision()));
        let offset = convert(&mut anchor);
        self.with(|state| {
            if state.pending.revision() == revision {
                state.anchor = anchor;
            }
        });
        offset
    }

    /// The byte range of a range in UTF-16 code units.
    ///
    /// A range that starts or ends inside a surrogate pair is widened to the whole character.
    fn utf8_range(&self, client: &dyn TextInputClient, range: &Range<usize>) -> Range<usize> {
        let start = self.to_utf8(client, range.start);
        if range.is_empty() {
            return start..start;
        }
        let mut end = self.to_utf8(client, range.end);
        if self.to_utf16(client, end) < range.end {
            // Inside a surrogate pair, or already at the end of the document.
            end = client.offset_by_utf16(end, 2);
        }
        start..end
    }

    /// The range in UTF-16 code units of a byte range.
    fn utf16_range(&self, client: &dyn TextInputClient, range: Range<usize>) -> Range<usize> {
        let start = self.to_utf16(client, range.start);
        start..start + client.utf16_len(range)
    }

    /// The text of exactly `range`, in UTF-16 code units. That can be half a surrogate pair.
    fn text(&self, client: &dyn TextInputClient, range: &Range<usize>) -> Vec<u16> {
        if client.traits().is_secret() {
            return Vec::new();
        }
        let utf8 = self.utf8_range(client, range);
        let skip = range.start.saturating_sub(self.to_utf16(client, utf8.start));
        client.text(utf8).encode_utf16().skip(skip).take(range.len()).collect()
    }
}

/// Something that the input method does to the document. Ranges are in UTF-16 code units.
#[derive(Clone, Debug)]
enum Operation {
    Replace {
        range: Range<usize>,
        text: String,
        /// The selection in the document after this.
        selection: Range<usize>,
        composing: bool,
    },
    Select(Range<usize>),
    /// The text in the range is being composed.
    Mark(Range<usize>),
    FinishComposition,
}

/// What to tell the system of a window's document, measured while the handler was at hand.
#[derive(Debug)]
enum Change {
    /// The input method has nothing to work on.
    Stop,
    /// Begin with a new context.
    Start(Status),
    Update {
        /// The replaced range in the old document and the length of what replaced it.
        text: Option<(Range<usize>, usize)>,
        selection: bool,
        layout: bool,
        traits: bool,
        status: Status,
    },
}

/// The state of a document that the system is told of.
#[derive(Debug)]
struct Status {
    generation: u64,
    revision: u64,
    selection: Range<usize>,
    traits: TextInputTraits,
}

/// The text input of one window.
pub(crate) struct WindowTextInput {
    id: WindowId,
    reports: Reports,
    context: RefCell<Option<Context>>,
    /// The generation of the document that the context is for, if there is a context.
    serving: Cell<Option<u64>>,
    /// The revision of the text that the offsets of the input method are for.
    seen_revision: Cell<u64>,
    /// The input method was told that the document holds a secret.
    secret: Cell<bool>,
    /// The input method is composing.
    composing: Cell<bool>,
    /// What it composes, in UTF-16 code units.
    composition: RefCell<Option<Range<usize>>>,
    /// Where the composition that last ended was, in UTF-16 code units, until the document next
    /// changes.
    ///
    /// Microsoft Pinyin deletes what it was composing once the composition was ended for it, as
    /// happens when the focus leaves, where the user expects the text to stay. It does so in a
    /// composition of its own, possibly much later and in the context that replaced the one it
    /// composed in. That deletion is refused.
    ended: RefCell<Option<Range<usize>>>,
    /// The document is not what the input method takes it for, so the context is to be replaced.
    out_of_step: Cell<bool>,
    /// What the input method did while the handler was in use, each with the generation of the
    /// document that it was for.
    queued: RefCell<Vec<(u64, Operation)>>,
}

impl WindowTextInput {
    fn new(id: WindowId) -> Self {
        Self {
            id,
            reports: Reports::new(),
            context: RefCell::default(),
            serving: Cell::default(),
            seen_revision: Cell::default(),
            secret: Cell::default(),
            composing: Cell::default(),
            composition: RefCell::default(),
            ended: RefCell::default(),
            out_of_step: Cell::default(),
            queued: RefCell::default(),
        }
    }

    fn hwnd(&self) -> HWND {
        self.id.into_raw() as HWND
    }

    fn has_keyboard_focus(&self) -> bool {
        // SAFETY: `GetFocus` has no preconditions.
        unsafe { GetFocus() == self.hwnd() }
    }

    /// The context is for the document that the handler has now.
    fn serves_current(&self) -> bool {
        self.serving.get() == Some(self.reports.generation())
    }

    /// The input method knows the text as it is now.
    fn is_text_seen(&self) -> bool {
        self.serves_current() && self.seen_revision.get() == self.reports.revision()
    }

    fn note_composition(&self, client: &dyn TextInputClient) {
        let range = client.composition().map(|range| self.reports.utf16_range(client, range));
        *self.composition.borrow_mut() = range;
    }

    /// The input method is done with what it composed, or there is no context for it any more.
    fn composition_ended(&self) {
        self.composing.set(false);
        if let Some(range) = self.composition.take() {
            *self.ended.borrow_mut() = Some(range);
        }
    }

    /// Carry out what the input method does to the document. Returns whether that was done as it
    /// asked.
    fn perform(
        &self,
        app: &mut dyn ApplicationHandler,
        operation: Operation,
        focused: bool,
    ) -> bool {
        if let Operation::Replace { range, text, .. } = &operation
            && self.ended.take().is_some_and(|ended| ended == *range && text.is_empty())
        {
            return false;
        }
        let done = with_text_input(app, self.id, |client| {
            if let Operation::FinishComposition = operation {
                if self.serves_current() {
                    self.reports.finish_composition(client);
                }
                return true;
            }
            if !focused {
                // An input method may delete what it is composing when the focus leaves, where the
                // user expects the text to stay.
                self.reports.finish_composition(client);
                return false;
            }
            if !self.is_text_seen() {
                return false;
            }
            let done = self.perform_on(client, operation);
            if self.reports.with(|state| state.pending.text.is_none()) {
                self.seen_revision.set(self.reports.revision());
            }
            self.note_composition(client);
            done
        })
        .unwrap_or(false);
        if !done {
            self.out_of_step.set(true);
        }
        done
    }

    fn perform_on(&self, client: &mut dyn TextInputClient, operation: Operation) -> bool {
        let reports = &self.reports;
        match operation {
            Operation::Replace { range, text, selection, composing } => {
                let target = reports.utf8_range(client, &range);
                let composition = composing.then(|| match client.composition() {
                    Some(old) => {
                        let end = old.end.max(target.end) - target.len() + text.len();
                        old.start.min(target.start)..end
                    },
                    None => target.start..target.start + text.len(),
                });
                let composition = composition.filter(|range| !range.is_empty());

                // `selection` is in the document after this, which is not there to measure yet.
                let target16 = reports.utf16_range(client, target.clone());
                let inserted16 = text.encode_utf16().count();
                let offset = |offset: usize| match offset.checked_sub(target16.start) {
                    None => reports.to_utf8(client, offset),
                    Some(offset) if offset < inserted16 => {
                        target.start + utf16_to_utf8(&text, offset)
                    },
                    Some(offset) => {
                        let old = target16.end + (offset - inserted16);
                        reports.to_utf8(client, old) - target.len() + text.len()
                    },
                };
                let selection = Selection::new(offset(selection.start), offset(selection.end));
                reports.edit(client, |client| client.edit(target, &text, selection, composition))
            },
            Operation::Select(range) => {
                let range = reports.utf8_range(client, &range);
                reports.select(client, range)
            },
            Operation::Mark(range) => {
                let range = reports.utf8_range(client, &range);
                let range = match client.composition() {
                    Some(old) => old.start.min(range.start)..old.end.max(range.end),
                    None => range,
                };
                range.is_empty() || reports.mark(client, range)
            },
            Operation::FinishComposition => {
                reports.finish_composition(client);
                true
            },
        }
    }

    /// Carry out an operation once the handler is free. Returns whether it will be, unless the
    /// application changes the text until then.
    fn queue(&self, operation: Operation, focused: bool) -> bool {
        let finishes = matches!(operation, Operation::FinishComposition);
        let valid = finishes || focused && self.is_text_seen();
        if valid {
            self.queued.borrow_mut().push((self.reports.generation(), operation));
        } else {
            self.out_of_step.set(true);
        }
        valid
    }

    fn perform_queued(&self, app: &mut dyn ApplicationHandler, focused: bool) {
        for (generation, operation) in self.queued.take() {
            if generation != self.reports.generation() {
                tracing::debug!("dropping what an input method did to another document");
                self.out_of_step.set(true);
                continue;
            }
            // The offsets of what comes after one that failed are off.
            let finishes = matches!(operation, Operation::FinishComposition);
            if finishes || !self.out_of_step.get() {
                self.perform(app, operation, focused);
            }
        }
    }

    /// The window gained or lost focus, and with it perhaps the document in it. To be called
    /// before the application is told.
    fn focus_changed(&self, app: &mut dyn ApplicationHandler) {
        // The input method won't end it in this document any more.
        with_text_input(app, self.id, |client| self.reports.finish_composition(client));
        self.reports.push(TextInputUpdate::Reset);
    }

    /// Find out what the application changed, at the end of one of its callbacks.
    fn poll(&self, app: &mut dyn ApplicationHandler, focused: bool) -> Option<Change> {
        self.perform_queued(app, focused);

        let updates = self.reports.take();
        let out_of_step = self.out_of_step.take();
        let serving = self.serving.get().is_some();
        // Text input only turns on when the application reports another document.
        if !self.reports.is_active() && !updates.reset {
            return None;
        }
        if updates.is_empty() && !out_of_step && serving == focused {
            return None;
        }
        if updates.text.is_some() {
            self.ended.take();
        }

        let change = with_text_input(app, self.id, |client| {
            let traits = client.traits();
            let has_composition = client.composition().is_some();
            let abandoned =
                self.composing.get() && self.composition.borrow().is_some() && !has_composition;
            let restart = !serving
                || updates.reset
                || out_of_step
                || abandoned
                || updates.text == Some(TextChange::Everything)
                || traits.is_secret() != self.secret.get();
            if has_composition && (restart || !focused || !self.composing.get()) {
                // The input method does not go on with it.
                self.reports.finish_composition(client);
            }
            if !focused {
                return serving.then_some(Change::Stop);
            }

            let status = Status {
                generation: updates.generation(),
                revision: updates.revision(),
                selection: self.reports.utf16_range(client, client.selection().range()),
                traits,
            };
            if restart {
                return Some(Change::Start(status));
            }
            self.note_composition(client);
            let text = match &updates.text {
                Some(TextChange::Replaced { range, new_len, utf16_delta }) => {
                    let new = range.start..range.start + new_len;
                    let new = self.reports.utf16_range(client, new);
                    let old_end = new.end.saturating_add_signed(-utf16_delta).max(new.start);
                    Some((new.start..old_end, new.len()))
                },
                _ => None,
            };
            Some(Change::Update {
                text,
                selection: updates.selection,
                layout: updates.layout,
                traits: updates.traits,
                status,
            })
        });
        self.reports.with(|state| state.active = change.is_some());
        change.unwrap_or_else(|| serving.then_some(Change::Stop))
    }

    /// Tell the system about a change.
    ///
    /// To be called once the handler is free again, since the system may ask for the document from
    /// within the notifications.
    fn apply(&self, runner: &Rc<EventLoopRunner>, change: Change) -> Result<()> {
        match change {
            Change::Stop => self.stop(),
            Change::Start(status) => {
                self.stop();
                let context = Context::new(runner, self.id, &status.traits)?;
                let system = context.system.clone();
                *self.context.borrow_mut() = Some(context);
                self.started(&status);
                system.NotifyFocusEnter()?;
            },
            Change::Update { text, selection, layout, traits, status } => {
                let Some(system) = self.context.borrow().as_ref().map(|c| c.system.clone()) else {
                    return Ok(());
                };
                self.seen_revision.set(status.revision);
                if traits {
                    set_traits(&system, &status.traits)?;
                }
                let new_selection = to_system_range(&status.selection);
                if let Some((range, new_len)) = text {
                    let new_len = clamp_offset(new_len);
                    system.NotifyTextChanged(to_system_range(&range), new_len, new_selection)?;
                } else if selection {
                    system.NotifySelectionChanged(new_selection)?;
                }
                if layout {
                    system.NotifyLayoutChanged()?;
                }
            },
        }
        Ok(())
    }

    fn started(&self, status: &Status) {
        self.serving.set(Some(status.generation));
        self.seen_revision.set(status.revision);
        self.secret.set(status.traits.is_secret());
    }

    fn stop(&self) {
        let context = self.context.take();
        self.serving.set(None);
        self.composition_ended();
        if let Some(context) = context {
            // What the input method does in response is refused, as the context is gone already.
            let _ = context.system.NotifyFocusLeave();
        }
    }

    /// The bounds of `range` and of the field, in the window's surface.
    fn layout(
        &self,
        client: &mut dyn TextInputClient,
        range: &Range<usize>,
    ) -> (text_input_client::Rect, text_input_client::Rect) {
        let field = client.bounds().unwrap_or_else(|| {
            let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            // SAFETY: `rect` is a valid `RECT`.
            unsafe { GetClientRect(self.hwnd(), &mut rect) };
            text_input_client::Rect::new(0.0, 0.0, rect.right as f64, rect.bottom as f64)
        });
        let range = self.reports.utf8_range(client, range);
        let caret = client.selection().focus_caret();
        let text = if range == (caret.offset..caret.offset) {
            client.caret_rect(caret)
        } else {
            client.rect_for_range(range)
        };
        (text.unwrap_or(field), field)
    }

    /// A rectangle in the window's surface, in screen coordinates.
    fn to_screen(&self, rect: text_input_client::Rect) -> Rect {
        let mut origin = POINT { x: 0, y: 0 };
        // SAFETY: `origin` is a valid `POINT`.
        unsafe { ClientToScreen(self.hwnd(), &mut origin) };
        Rect {
            X: (rect.x0 + origin.x as f64) as f32,
            Y: (rect.y0 + origin.y as f64) as f32,
            Width: (rect.x1 - rect.x0) as f32,
            Height: (rect.y1 - rect.y0) as f32,
        }
    }
}

/// The text input of an event loop's windows.
#[derive(Default)]
pub(crate) struct TextInputState {
    /// Whether this thread can create text input contexts.
    available: OnceCell<bool>,
    windows: RefCell<Vec<Rc<WindowTextInput>>>,
    /// Creating a context failed, so it is not tried again.
    unavailable: Cell<bool>,
}

/// What [`TextInputState::poll`] found.
pub(crate) struct Changes(Vec<(Rc<WindowTextInput>, Change)>);

impl TextInputState {
    /// Whether the system's text input can be used. If not, `windo_common::text_input` applies
    /// `WindowEvent::Ime` (IMM32) to the documents instead.
    pub(crate) fn is_available(&self) -> bool {
        *self.available.get_or_init(|| CoreTextServicesManager::GetForCurrentView().is_ok())
    }

    /// Serve a window, until [`remove`](Self::remove).
    pub(crate) fn add(&self, id: WindowId) -> Reports {
        let window = WindowTextInput::new(id);
        let reports = window.reports.clone();
        self.windows.borrow_mut().push(Rc::new(window));
        reports
    }

    pub(crate) fn remove(&self, id: WindowId) {
        if let Some(window) = self.window(id) {
            self.windows.borrow_mut().retain(|window| window.id != id);
            window.stop();
        }
    }

    fn window(&self, id: WindowId) -> Option<Rc<WindowTextInput>> {
        self.windows.borrow().iter().find(|window| window.id == id).cloned()
    }

    /// The handler has a document for the window, which the system works on.
    pub(crate) fn is_active(&self, id: WindowId) -> bool {
        self.window(id).is_some_and(|window| window.reports.is_active())
    }

    /// The window gained or lost focus. To be called before the application is told.
    pub(crate) fn focus_changed(&self, app: &mut dyn ApplicationHandler, id: WindowId) {
        if let Some(window) = self.window(id) {
            window.focus_changed(app);
        }
    }

    /// The window's position on screen changed, which is where input methods show their windows.
    pub(crate) fn window_moved(&self, id: WindowId) {
        if let Some(window) = self.window(id) {
            window.reports.push(TextInputUpdate::LayoutChanged);
        }
    }

    /// Collect what the application changed. To be called after every handler callback, while the
    /// handler is still held.
    pub(crate) fn poll(&self, app: &mut dyn ApplicationHandler) -> Changes {
        if self.unavailable.get() {
            return Changes(Vec::new());
        }
        let windows = self.windows.borrow().clone();
        let changes = windows.into_iter().filter_map(|window| {
            let change = window.poll(app, window.has_keyboard_focus())?;
            Some((window, change))
        });
        Changes(changes.collect())
    }

    /// Tell the system about the changes, once the handler is free again.
    pub(crate) fn apply(&self, runner: &Rc<EventLoopRunner>, changes: Changes) {
        for (window, change) in changes.0 {
            let Err(error) = window.apply(runner, change) else {
                continue;
            };
            tracing::warn!("failed to tell the system of a text input document: {error}");
            if window.serving.get().is_none() {
                window.reports.with(|state| state.active = false);
                self.unavailable.set(true);
            }
        }
    }

    /// Let go of the system's text input, until the event loop runs again.
    pub(crate) fn suspend(&self) {
        let windows = self.windows.borrow().clone();
        for window in windows {
            window.stop();
            window.reports.push(TextInputUpdate::Reset);
        }
    }
}

thread_local! {
    /// What the contexts of this thread are for, by [`Context::id`].
    ///
    /// The system can hold on to event handlers after their context is gone, and release them on
    /// any thread. So they own nothing but the key to this.
    static CONTEXTS: RefCell<HashMap<u64, (Weak<EventLoopRunner>, WindowId)>> = RefCell::default();
}

/// The system's text input context for a document.
struct Context {
    /// Tells this context from an earlier one of the window, whose events may still arrive.
    id: u64,
    system: CoreTextEditContext,
}

impl Drop for Context {
    fn drop(&mut self) {
        // This fails when the thread is exiting, and then the entry is gone anyway.
        let _ = CONTEXTS.try_with(|contexts| contexts.borrow_mut().remove(&self.id));
    }
}

/// What the event handlers of the context `id` work on, unless it was replaced.
fn lookup(id: u64) -> Option<(Rc<EventLoopRunner>, Rc<WindowTextInput>)> {
    let (runner, window) =
        CONTEXTS.try_with(|contexts| contexts.borrow().get(&id).cloned()).ok().flatten()?;
    let runner = runner.upgrade()?;
    let window = runner.text_input().window(window)?;
    let is_current = window.context.borrow().as_ref().is_some_and(|context| context.id == id);
    is_current.then_some((runner, window))
}

/// Read the document for the context `id`. Returns `None` if there is none, or it can't be reached
/// because the handler is in use.
fn read<R>(
    id: u64,
    callback: impl FnOnce(&WindowTextInput, &mut dyn TextInputClient) -> R,
) -> Option<R> {
    let (runner, window) = lookup(id)?;
    let result = runner.with_handler(|app| {
        if !window.serves_current() {
            return None;
        }
        with_text_input(app, window.id, |client| callback(&window, client))
    });
    result.flatten()
}

/// Carry out what the input method does in the context `id`. Returns whether that was, or will be,
/// done as it asked.
fn perform(id: u64, operation: impl FnOnce(&WindowTextInput) -> Operation) -> bool {
    let Some((runner, window)) = lookup(id) else {
        return false;
    };
    let operation = operation(&window);
    let focused = window.has_keyboard_focus();
    if runner.should_buffer() {
        window.queue(operation, focused)
    } else {
        runner.with_handler(|app| window.perform(app, operation, focused)).unwrap_or(false)
    }
}

fn clamp_offset(offset: usize) -> i32 {
    offset.min(i32::MAX as usize) as i32
}

fn to_system_range(range: &Range<usize>) -> CoreTextRange {
    CoreTextRange {
        StartCaretPosition: clamp_offset(range.start),
        EndCaretPosition: clamp_offset(range.end),
    }
}

fn from_system_range(range: CoreTextRange) -> Range<usize> {
    let start = range.StartCaretPosition.max(0) as usize;
    start..(range.EndCaretPosition.max(0) as usize).max(start)
}

/// The byte offset in `text` of an offset in UTF-16 code units, rounded down to a character.
fn utf16_to_utf8(text: &str, offset: usize) -> usize {
    let mut units = 0;
    let end = text.char_indices().find(|(_, c)| {
        units += c.len_utf16();
        units > offset
    });
    end.map_or(text.len(), |(index, _)| index)
}

fn input_scope(traits: &TextInputTraits) -> CoreTextInputScope {
    match traits.purpose {
        Purpose::Password => CoreTextInputScope::Password,
        Purpose::Pin => CoreTextInputScope::PasswordNumeric,
        Purpose::Number => CoreTextInputScope::Number,
        Purpose::Phone => CoreTextInputScope::TelephoneNumber,
        Purpose::Url => CoreTextInputScope::Url,
        Purpose::Email => CoreTextInputScope::EmailAddress,
        Purpose::Search => CoreTextInputScope::Search,
        Purpose::Date => CoreTextInputScope::Date,
        Purpose::Time => CoreTextInputScope::Time,
        _ => CoreTextInputScope::Text,
    }
}

fn set_traits(context: &CoreTextEditContext, traits: &TextInputTraits) -> Result<()> {
    context.SetInputScope(input_scope(traits))?;
    context.SetIsReadOnly(traits.read_only)
}

impl Context {
    fn new(
        runner: &Rc<EventLoopRunner>,
        window: WindowId,
        traits: &TextInputTraits,
    ) -> Result<Self> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);

        let system = CoreTextServicesManager::GetForCurrentView()?.CreateEditContext()?;
        system.SetInputPaneDisplayPolicy(CoreTextInputPaneDisplayPolicy::Automatic)?;
        set_traits(&system, traits)?;
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        register(&system, id)?;
        CONTEXTS.with_borrow_mut(|contexts| contexts.insert(id, (Rc::downgrade(runner), window)));
        Ok(Self { id, system })
    }
}

/// Add the event handlers of the context `id`.
fn register(context: &CoreTextEditContext, id: u64) -> Result<()> {
    context.TextRequested(&TypedEventHandler::new(
        move |_, args: Ref<'_, CoreTextTextRequestedEventArgs>| {
            let request = args.ok()?.Request()?;
            let range = from_system_range(request.Range()?);
            match read(id, |window, client| window.reports.text(client, &range)) {
                Some(text) => request.SetText(&HSTRING::from_wide(&text)),
                None => Ok(()),
            }
        },
    ))?;

    context.SelectionRequested(&TypedEventHandler::new(
        move |_, args: Ref<'_, CoreTextSelectionRequestedEventArgs>| {
            let request = args.ok()?.Request()?;
            let selection = read(id, |window, client| {
                window.reports.utf16_range(client, client.selection().range())
            });
            match selection {
                Some(selection) => request.SetSelection(to_system_range(&selection)),
                None => Ok(()),
            }
        },
    ))?;

    context.LayoutRequested(&TypedEventHandler::new(
        move |_, args: Ref<'_, CoreTextLayoutRequestedEventArgs>| {
            let request = args.ok()?.Request()?;
            let range = from_system_range(request.Range()?);
            let bounds = read(id, |window, client| {
                let (text, field) = window.layout(client, &range);
                (window.to_screen(text), window.to_screen(field))
            });
            if let Some((text, field)) = bounds {
                let bounds = request.LayoutBounds()?;
                bounds.SetTextBounds(text)?;
                bounds.SetControlBounds(field)?;
            }
            Ok(())
        },
    ))?;

    context.TextUpdating(&TypedEventHandler::new(
        move |_, args: Ref<'_, CoreTextTextUpdatingEventArgs>| {
            let args = args.ok()?;
            let range = from_system_range(args.Range()?);
            let text = args.Text()?.to_string_lossy();
            let selection = from_system_range(args.NewSelection()?);
            let done = perform(id, |window| Operation::Replace {
                range,
                text,
                selection,
                composing: window.composing.get(),
            });
            args.SetResult(if done {
                CoreTextTextUpdatingResult::Succeeded
            } else {
                CoreTextTextUpdatingResult::Failed
            })
        },
    ))?;

    context.SelectionUpdating(&TypedEventHandler::new(
        move |_, args: Ref<'_, CoreTextSelectionUpdatingEventArgs>| {
            let args = args.ok()?;
            let range = from_system_range(args.Selection()?);
            let done = perform(id, |_| Operation::Select(range));
            args.SetResult(if done {
                CoreTextSelectionUpdatingResult::Succeeded
            } else {
                CoreTextSelectionUpdatingResult::Failed
            })
        },
    ))?;

    // The input method styles the clauses of what it is composing. That is the only way it says
    // that text which is already in the document is being composed, as happens when it reconverts.
    context.FormatUpdating(&TypedEventHandler::new(
        move |_, args: Ref<'_, CoreTextFormatUpdatingEventArgs>| {
            let range = from_system_range(args.ok()?.Range()?);
            if lookup(id).is_some_and(|(_, window)| window.composing.get()) {
                perform(id, |_| Operation::Mark(range));
            }
            Ok(())
        },
    ))?;

    context.CompositionStarted(&TypedEventHandler::new(move |_, _| {
        if let Some((_, window)) = lookup(id) {
            window.composition_ended();
            window.composing.set(true);
        }
        Ok(())
    }))?;

    context.CompositionCompleted(&TypedEventHandler::new(move |_, _| {
        perform(id, |window| {
            window.composition_ended();
            Operation::FinishComposition
        });
        Ok(())
    }))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use windo_core::event::WindowEvent;
    use windo_core::event_loop::ActiveEventLoop;
    use windo_core::text_input::UpdateSink;
    use windo_core::text_input::text_input_client::SimpleDocument;

    use super::*;

    struct App(Option<SimpleDocument>);

    impl ApplicationHandler for App {
        fn can_create_surfaces(&mut self, _: &dyn ActiveEventLoop) {}

        fn window_event(&mut self, _: &dyn ActiveEventLoop, _: WindowId, _: WindowEvent) {}

        fn text_input(&mut self, _: WindowId, f: &mut dyn FnMut(&mut dyn TextInputClient)) {
            if let Some(document) = &mut self.0 {
                f(document);
            }
        }
    }

    impl App {
        fn document(&mut self) -> &mut SimpleDocument {
            self.0.as_mut().unwrap()
        }

        fn text(&self) -> &str {
            self.0.as_ref().unwrap().as_str()
        }
    }

    fn document(input: &WindowTextInput, text: &str) -> SimpleDocument {
        let mut document = SimpleDocument::new(text);
        let reports = input.reports.clone();
        document.set_update_sink(UpdateSink::new(move |update| reports.push(update)));
        document
    }

    /// What `WindowTextInput::apply` does, without a system.
    fn apply(input: &WindowTextInput, change: &Change) {
        match change {
            Change::Stop => input.stop(),
            Change::Start(status) => {
                input.stop();
                input.started(status);
            },
            Change::Update { status, .. } => input.seen_revision.set(status.revision),
        }
    }

    fn setup(text: &str) -> (App, WindowTextInput) {
        let input = WindowTextInput::new(WindowId::from_raw(1));
        let mut app = App(Some(document(&input, text)));
        let change = input.poll(&mut app, true).unwrap();
        assert!(matches!(change, Change::Start(_)));
        apply(&input, &change);
        assert!(input.poll(&mut app, true).is_none());
        (app, input)
    }

    fn replace(range: Range<usize>, text: &str, caret: usize, composing: bool) -> Operation {
        Operation::Replace { range, text: text.into(), selection: caret..caret, composing }
    }

    fn compose(input: &WindowTextInput, app: &mut App, range: Range<usize>, text: &str) {
        input.composing.set(true);
        let caret = range.start + text.encode_utf16().count();
        assert!(input.perform(app, replace(range, text, caret, true), true));
    }

    #[test]
    fn own_edits_are_not_reported_back() {
        let (mut app, input) = setup("👋!");
        compose(&input, &mut app, 2..2, "か");
        assert_eq!(app.text(), "👋か!");
        assert_eq!(app.document().composition(), Some(4..7));
        assert_eq!(app.document().selection(), Selection::caret(7));
        assert_eq!(*input.composition.borrow(), Some(2..3));
        assert!(input.perform(&mut app, Operation::Select(2..2), true));
        assert!(input.poll(&mut app, true).is_none());
    }

    #[test]
    fn selection_after_an_edit() {
        for (selection, expected) in
            [(0..2, 0..4), (2..5, 4..9), (3..4, 4..8), (5..6, 9..10), (4..99, 8..10)]
        {
            let (mut app, input) = setup("👋abc");
            let text = "👋x".to_owned();
            let edit = Operation::Replace { range: 2..4, text, selection, composing: false };
            assert!(input.perform(&mut app, edit, true));
            assert_eq!(app.text(), "👋👋xc");
            assert_eq!(app.document().selection().range(), expected);
        }
    }

    #[test]
    fn application_edits_are_told_in_utf16() {
        let (mut app, input) = setup("👋ab");
        app.document().set_selection(Selection::caret(6));
        app.document().replace(4..5, "👋👋");
        app.document().replace(0..4, "x");
        let change = input.poll(&mut app, true).unwrap();
        let Change::Update { text, status, .. } = change else { panic!("{change:?}") };
        assert_eq!(text, Some((0..3, 5)));
        assert_eq!(status.selection, 6..6);
    }

    #[test]
    fn stale_offsets_are_refused() {
        let (mut app, input) = setup("abc");
        app.document().replace(0..0, "__");
        assert!(!input.perform(&mut app, replace(1..2, "X", 2, false), true));
        assert!(matches!(input.poll(&mut app, true), Some(Change::Start(_))));
        assert_eq!(app.text(), "__abc");
    }

    #[test]
    fn edits_made_while_busy_are_applied_later() {
        let (mut app, input) = setup("a");
        input.composing.set(true);
        assert!(input.queue(replace(1..1, "か", 2, true), true));
        assert!(input.queue(replace(1..2, "かき", 3, true), true));
        input.composition_ended();
        assert!(input.queue(Operation::FinishComposition, true));
        assert!(input.poll(&mut app, true).is_none());
        assert_eq!(app.text(), "aかき");
        assert_eq!(app.document().composition(), None);
    }

    #[test]
    fn edits_made_while_busy_need_the_same_text() {
        let (mut app, input) = setup("abc");
        assert!(input.queue(replace(1..2, "X", 2, false), true));
        app.document().replace(0..0, "__");
        assert!(!input.queue(replace(1..2, "Y", 2, false), true));
        assert!(matches!(input.poll(&mut app, true), Some(Change::Start(_))));
        assert_eq!(app.text(), "__abc");
    }

    #[test]
    fn edits_made_while_busy_do_not_reach_another_document() {
        let (mut app, input) = setup("");
        assert!(input.queue(replace(0..0, "X", 1, false), true));
        app.0 = Some(document(&input, "b"));
        input.reports.push(TextInputUpdate::Reset);
        assert!(!input.queue(replace(0..0, "Y", 1, false), true));
        assert!(matches!(input.poll(&mut app, true), Some(Change::Start(_))));
        assert_eq!(app.text(), "b");
    }

    #[test]
    fn refused_edits_restart_the_input_method() {
        let (mut app, input) = setup("");
        compose(&input, &mut app, 0..0, "か");
        app.document().traits.read_only = true;
        assert!(!input.perform(&mut app, replace(0..1, "かき", 2, true), true));
        let change = input.poll(&mut app, true).unwrap();
        assert!(matches!(change, Change::Start(_)));
        assert_eq!(app.document().composition(), None);
        assert_eq!(app.text(), "か");
        apply(&input, &change);
        assert!(input.poll(&mut app, true).is_none());
    }

    #[test]
    fn application_ends_a_composition() {
        let (mut app, input) = setup("");
        compose(&input, &mut app, 0..0, "か");
        app.document().finish_composition();
        let change = input.poll(&mut app, true).unwrap();
        assert!(matches!(change, Change::Start(_)));
        apply(&input, &change);
        // As Microsoft Pinyin does.
        assert!(!input.perform(&mut app, replace(0..1, "", 0, true), true));
        assert_eq!(app.text(), "か");
        assert!(input.poll(&mut app, true).is_none());
    }

    #[test]
    fn a_composition_ends_with_window_focus() {
        let (mut app, input) = setup("");
        compose(&input, &mut app, 0..0, "か");
        input.focus_changed(&mut app);
        assert_eq!(app.document().composition(), None);
        let change = input.poll(&mut app, false).unwrap();
        assert!(matches!(change, Change::Stop));
        apply(&input, &change);
        assert!(!input.perform(&mut app, replace(0..1, "", 0, true), true));
        input.focus_changed(&mut app);
        assert!(matches!(input.poll(&mut app, true), Some(Change::Start(_))));
        assert_eq!(app.text(), "か");
    }

    #[test]
    fn text_input_turns_on_with_a_reset() {
        let (mut app, input) = setup("");
        app.0 = None;
        input.reports.push(TextInputUpdate::Reset);
        apply(&input, &input.poll(&mut app, true).unwrap());
        assert!(!input.reports.is_active());
        app.0 = Some(document(&input, ""));
        assert!(input.poll(&mut app, true).is_none());
        input.reports.push(TextInputUpdate::Reset);
        assert!(matches!(input.poll(&mut app, true), Some(Change::Start(_))));
    }

    #[test]
    fn reading() {
        let (mut app, input) = setup("x👋ab");
        let units: Vec<u16> = "x👋ab".encode_utf16().collect();
        for range in [0..5, 0..2, 2..4, 2..3, 1..1, 4..5] {
            assert_eq!(input.reports.text(app.document(), &range), units[range]);
        }
        assert_eq!(input.reports.text(app.document(), &(3..99)), units[3..]);
        app.document().traits.purpose = Purpose::Password;
        assert!(input.reports.text(app.document(), &(0..5)).is_empty());
    }
}
