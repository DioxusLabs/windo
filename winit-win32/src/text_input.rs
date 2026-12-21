//! Text input through the handler's [`TextInputClient`] document, on `CoreTextEditContext`.
//!
//! `Windows.UI.Text.Core` is the WinRT face of the Text Services Framework: the system reads
//! and edits a document that the application owns, through events raised on the thread that
//! created the context. It needs no `CoreWindow`: a context created on a thread with a plain
//! Win32 message loop serves whichever of the thread's windows has keyboard focus, which is
//! what [`CoreTextEditContext::NotifyFocusEnter`] and `NotifyFocusLeave` are called for.
//!
//! A window gets a context for as long as the handler returns a document for it. Windows
//! without one, and handlers that never return one, keep winit's IMM32 path and
//! `WindowEvent::Ime`.
//!
//! Keys that the input method does not consume are not part of this: they arrive as
//! `WindowEvent::KeyboardInput`, the application edits its document, and the system is told
//! through `windo_core::Window::send_ime_update`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use text_input_client::{
    Purpose, Selection, TextInputClient, TextInputTraits, TextInputUpdate, UpdateQueue,
};
use windo_core::Handler;
use windows::Foundation::{Rect, TypedEventHandler};
use windows::UI::Text::Core::{
    CoreTextEditContext, CoreTextFormatUpdatingEventArgs, CoreTextInputPaneDisplayPolicy,
    CoreTextInputScope, CoreTextLayoutRequestedEventArgs, CoreTextRange,
    CoreTextSelectionRequestedEventArgs, CoreTextSelectionUpdatingEventArgs,
    CoreTextSelectionUpdatingResult, CoreTextServicesManager, CoreTextTextRequestedEventArgs,
    CoreTextTextUpdatingEventArgs, CoreTextTextUpdatingResult,
};
use windows::core::{Error, HSTRING, Ref, Result};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
use winit_core::window::WindowId;

use crate::event_loop::runner::EventLoopRunner;

/// Whether this thread can create text input contexts.
pub(crate) fn is_available() -> bool {
    CoreTextServicesManager::GetForCurrentView().is_ok()
}

/// A value that is only touched on the thread it was created on.
///
/// WinRT event handlers have to be `Send`, but a `CoreTextEditContext` raises its events on
/// the thread that created it.
struct ThreadBound<T> {
    value: T,
    thread: std::thread::ThreadId,
}

// SAFETY: The value is only reachable through `get`, which checks the thread. It is dropped
// with the context that holds the handler, which is not `Send`.
unsafe impl<T> Send for ThreadBound<T> {}

impl<T> ThreadBound<T> {
    fn new(value: T) -> Self {
        Self { value, thread: std::thread::current().id() }
    }

    fn get(&self) -> &T {
        assert_eq!(self.thread, std::thread::current().id(), "text input event on another thread");
        &self.value
    }
}

/// What a window was asked through `windo_core::Window`, and what it has to know to answer.
#[derive(Debug, Default)]
pub(crate) struct Pending {
    /// What the application said changed in its document, until the system is told.
    updates: UpdateQueue,
    /// The handler has a document for the window.
    active: bool,
}

/// The [`Pending`] of an event loop's windows, which the windows share with the event loop.
#[derive(Clone, Debug, Default)]
pub(crate) struct SharedPending(Arc<Mutex<HashMap<WindowId, Pending>>>);

impl SharedPending {
    fn lock(&self) -> MutexGuard<'_, HashMap<WindowId, Pending>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// `windo_core::Window::send_ime_update` for the window.
    pub(crate) fn push(&self, window: WindowId, update: TextInputUpdate) {
        self.lock().entry(window).or_default().updates.push(update);
    }

    /// The handler has a document for the window, as of the last handler callback.
    pub(crate) fn is_active(&self, window: WindowId) -> bool {
        self.lock().get(&window).is_some_and(|pending| pending.active)
    }

    fn set_active(&self, window: WindowId, active: bool) {
        let mut windows = self.lock();
        if active || windows.contains_key(&window) {
            windows.entry(window).or_default().active = active;
        }
    }

    /// Take what the window was told changed.
    fn take(&self, window: WindowId) -> Vec<TextInputUpdate> {
        let mut windows = self.lock();
        let Some(pending) = windows.get_mut(&window) else {
            return Vec::new();
        };
        std::iter::from_fn(|| pending.updates.pop()).collect()
    }
}

/// The text input contexts of an event loop's windows.
#[derive(Default)]
pub(crate) struct TextInputState {
    pending: SharedPending,
    windows: RefCell<HashMap<WindowId, Rc<Context>>>,
    /// Where the composition that last ended in a window was, in UTF-16 code units, until the
    /// document next changes.
    ///
    /// Microsoft Pinyin deletes what it was composing once the composition was ended for it, as
    /// happens when the focus leaves, where the user expects the text to stay. It does so in a
    /// composition of its own, possibly much later and in the context that replaced the one it
    /// composed in. That deletion is refused.
    ended: RefCell<HashMap<WindowId, (i32, i32)>>,
    /// Creating a context failed, so it is not tried again.
    unavailable: Cell<bool>,
}

/// The text input context of one window.
pub(crate) struct Context {
    hwnd: HWND,
    context: CoreTextEditContext,
    /// Tells this context from an earlier one of the window, whose events may still arrive.
    id: u64,
    /// Whether the context was last told that it has focus.
    focused: Cell<bool>,
    /// The input method tried to change the document after the focus left. The context is to be
    /// replaced, as it no longer agrees with the document.
    abandoned: Cell<bool>,
    /// The input method is composing.
    composing: Cell<bool>,
    /// What it composes, in UTF-16 code units.
    composition: Cell<Option<(i32, i32)>>,
    /// The length of the document in UTF-16 code units, as the system last saw it.
    ///
    /// `TextInputUpdate::TextChanged` gives the replaced range in bytes of the document before
    /// the edit, which can no longer be measured in UTF-16 once the edit is made. The text
    /// after the edit did not change though, so the old end is this length less the UTF-16
    /// length of what follows the edit now.
    len_utf16: Cell<usize>,
}

/// What the application did to a window's document during a handler callback, measured while
/// the handler was at hand.
pub(crate) struct Change {
    window: WindowId,
    /// The handler has a document for the window.
    active: bool,
    /// The document reported [`TextInputUpdate::Reset`], or there is no context yet.
    reset: bool,
    /// The replaced range in the old document and the length of what replaced it.
    text: Option<(CoreTextRange, i32)>,
    selection_changed: bool,
    layout_changed: bool,
    selection: CoreTextRange,
    len_utf16: usize,
    traits: Option<TextInputTraits>,
}

/// One edit that has the effect of `first` followed by `second`.
///
/// Both are a replaced byte range and the length of its replacement, each in the document as it
/// was before that edit; so is the result, for the document before `first`.
fn merge_edits(
    first: (Range<usize>, usize),
    second: (Range<usize>, usize),
) -> (Range<usize>, usize) {
    let (a, a_len) = first;
    let (b, b_len) = second;
    // The end of what `first` inserted, in the document that `second` edits.
    let a_new_end = a.start + a_len;
    let start = a.start.min(b.start);
    // The end of the combined edit in the document between the two edits.
    let mid_end = a_new_end.max(b.end);
    let old_end = a.end + (mid_end - a_new_end);
    let new_len = (mid_end - start) - (b.end - b.start) + b_len;
    (start..old_end, new_len)
}

fn to_range(start: usize, end: usize) -> CoreTextRange {
    let clamp = |offset: usize| offset.min(i32::MAX as usize) as i32;
    CoreTextRange { StartCaretPosition: clamp(start), EndCaretPosition: clamp(end) }
}

/// The byte range of a range in UTF-16 code units.
fn byte_range(client: &dyn TextInputClient, range: CoreTextRange) -> Range<usize> {
    let start16 = range.StartCaretPosition.max(0) as usize;
    let end16 = (range.EndCaretPosition.max(0) as usize).max(start16);
    let start = client.utf16_to_utf8(start16);
    let end = client.offset_by_utf16(start, (end16 - start16) as isize);
    start..end
}

/// The range in UTF-16 code units of a byte range.
fn utf16_range(client: &dyn TextInputClient, range: Range<usize>) -> CoreTextRange {
    let start = client.utf8_to_utf16(range.start);
    to_range(start, start + client.utf16_len(range))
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

impl TextInputState {
    /// What the windows of this event loop are asked through `windo_core::Window`.
    pub(crate) fn pending(&self) -> SharedPending {
        self.pending.clone()
    }

    /// Drop what the window was told changed: the system made these changes itself, or is
    /// told of them another way.
    pub(crate) fn discard_updates(&self, window: WindowId) {
        self.pending.take(window);
    }

    /// The window is gone.
    pub(crate) fn forget(&self, window: WindowId) {
        self.remove(window);
        self.pending.lock().remove(&window);
    }

    /// Collect what the application did to each window's document.
    ///
    /// Called after every handler callback, while the handler is still held.
    pub(crate) fn poll(
        &self,
        app: &mut dyn Handler,
        windows: &[WindowId],
        changes: &mut Vec<Change>,
    ) {
        if self.unavailable.get() {
            return;
        }
        for &window in windows {
            let updates = self.pending.take(window);
            let context = self.windows.borrow().get(&window).cloned();
            let client = app.text_input(window);
            self.pending.set_active(window, client.is_some());
            let Some(client) = client else {
                if context.is_some() {
                    changes.push(Change::inactive(window));
                }
                continue;
            };

            // An input method may delete what it is composing when the focus leaves, where the
            // user expects the text to stay. So the document keeps it, and the context goes
            // without the input method having a say.
            if let Some(context) = &context
                && (context.abandoned.get()
                    || context.composing.get()
                        && context.focused.get()
                        && !context.has_keyboard_focus())
            {
                client.finish_composition();
                self.discard_updates(window);
                changes.push(Change::inactive(window));
                continue;
            }

            let mut change = Change::inactive(window);
            change.active = true;
            change.reset = context.is_none();
            let mut text = None;
            for update in updates {
                match update {
                    TextInputUpdate::TextChanged { range, new_len } => {
                        self.ended.borrow_mut().remove(&window);
                        text = Some(match text {
                            Some(first) => merge_edits(first, (range, new_len)),
                            None => (range, new_len),
                        });
                    },
                    TextInputUpdate::SelectionChanged => change.selection_changed = true,
                    TextInputUpdate::LayoutChanged => change.layout_changed = true,
                    TextInputUpdate::TraitsChanged => change.traits = Some(client.traits()),
                    TextInputUpdate::Reset => change.reset = true,
                    _ => {},
                }
            }

            // The input method ended its composition while the document was out of reach.
            if context.as_ref().is_some_and(|context| !context.composing.get())
                && client.composition().is_some()
            {
                client.finish_composition();
                self.discard_updates(window);
            }

            let focus_changed = context
                .as_ref()
                .is_some_and(|context| context.focused.get() != context.has_keyboard_focus());
            let changed = change.reset
                || text.is_some()
                || change.selection_changed
                || change.layout_changed
                || change.traits.is_some();
            if !changed && !focus_changed {
                continue;
            }

            let len = client.len();
            if change.reset {
                change.len_utf16 = client.utf16_len(0..len);
                change.traits = Some(client.traits());
            } else if let (Some((range, new_len)), Some(context)) = (text, &context) {
                let new_end = (range.start + new_len).min(len);
                let start = client.utf8_to_utf16(range.start);
                let inserted = client.utf16_len(range.start..new_end);
                let old_len = context.len_utf16.get();
                let old_end = old_len.saturating_sub(client.utf16_len(new_end..len)).max(start);
                change.text = Some((to_range(start, old_end), inserted as i32));
                change.len_utf16 = old_len - (old_end - start) + inserted;
            }
            change.selection = utf16_range(client, client.selection().range());
            changes.push(change);
        }
    }

    /// Tell the system about the changes.
    ///
    /// Called once the handler is free again, since the system may ask for the document from
    /// within these notifications.
    pub(crate) fn apply(&self, runner: &Rc<EventLoopRunner>, changes: Vec<Change>) {
        for change in changes {
            let context = self.windows.borrow().get(&change.window).cloned();
            if !change.active {
                self.remove(change.window);
                continue;
            }

            let context = match context {
                Some(context) if !change.reset => context,
                _ => {
                    // A new context is the only way to make the input method drop what it
                    // knows of the document.
                    self.remove(change.window);
                    match Context::new(runner, &change) {
                        Ok(context) => {
                            let context = Rc::new(context);
                            self.windows.borrow_mut().insert(change.window, context.clone());
                            context
                        },
                        Err(error) => {
                            tracing::warn!("failed to create a text input context: {error}");
                            self.unavailable.set(true);
                            return;
                        },
                    }
                },
            };

            if let Err(error) = context.notify(&change) {
                tracing::warn!("failed to notify the text input context: {error}");
            }
            if !context.composing.get() {
                runner.with_text_input(change.window, |_, client| {
                    if client.composition().is_some() {
                        client.finish_composition();
                        runner.text_input().discard_updates(change.window);
                    }
                });
            }
        }
    }

    pub(crate) fn context(&self, window: WindowId) -> Option<Rc<Context>> {
        self.windows.borrow().get(&window).cloned()
    }

    /// The window's position on screen changed.
    pub(crate) fn window_moved(&self, window: WindowId) {
        let context = self.windows.borrow().get(&window).cloned();
        if let Some(context) = context {
            let _ = context.context.NotifyLayoutChanged();
        }
    }

    pub(crate) fn remove(&self, window: WindowId) {
        let context = self.windows.borrow_mut().remove(&window);
        if let Some(ended) = context.as_ref().and_then(|context| context.composition.take()) {
            self.ended.borrow_mut().insert(window, ended);
        }
        if let Some(context) = context
            && context.focused.replace(false)
        {
            let _ = context.context.NotifyFocusLeave();
        }
    }

    pub(crate) fn clear(&self) {
        let windows: Vec<WindowId> = self.windows.borrow().keys().copied().collect();
        for window in windows {
            self.remove(window);
        }
    }
}

impl Change {
    fn inactive(window: WindowId) -> Self {
        Self {
            window,
            active: false,
            reset: false,
            text: None,
            selection_changed: false,
            layout_changed: false,
            selection: CoreTextRange::default(),
            len_utf16: 0,
            traits: None,
        }
    }
}

impl Context {
    fn new(runner: &Rc<EventLoopRunner>, change: &Change) -> Result<Self> {
        let context = CoreTextServicesManager::GetForCurrentView()?.CreateEditContext()?;
        context.SetInputPaneDisplayPolicy(CoreTextInputPaneDisplayPolicy::Automatic)?;
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let this = Self {
            hwnd: change.window.into_raw() as HWND,
            context,
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            focused: Cell::new(false),
            abandoned: Cell::new(false),
            composing: Cell::new(false),
            composition: Cell::new(None),
            len_utf16: Cell::new(change.len_utf16),
        };
        this.register(runner, change.window)?;
        Ok(this)
    }

    fn has_keyboard_focus(&self) -> bool {
        // SAFETY: `GetFocus` has no preconditions.
        unsafe { GetFocus() == self.hwnd }
    }

    fn note_composition(&self, client: &dyn TextInputClient) {
        self.composition.set(client.composition().map(|range| {
            let range = utf16_range(client, range);
            (range.StartCaretPosition, range.EndCaretPosition)
        }));
    }

    /// Bring the context in line with the document.
    fn notify(&self, change: &Change) -> Result<()> {
        if let Some(traits) = &change.traits {
            self.context.SetInputScope(input_scope(traits))?;
            self.context.SetIsReadOnly(traits.read_only)?;
        }
        if !change.reset {
            if let Some((range, new_len)) = change.text {
                self.len_utf16.set(change.len_utf16);
                self.context.NotifyTextChanged(range, new_len, change.selection)?;
            } else if change.selection_changed {
                self.context.NotifySelectionChanged(change.selection)?;
            }
            if change.layout_changed {
                self.context.NotifyLayoutChanged()?;
            }
        }

        let focus = self.has_keyboard_focus();
        if self.focused.replace(focus) != focus {
            if focus {
                self.context.NotifyFocusEnter()?;
            } else {
                self.context.NotifyFocusLeave()?;
                // Losing focus ends the composition, without `CompositionCompleted`.
                self.composing.set(false);
            }
        }
        Ok(())
    }

    /// A rectangle in the window's surface, in screen coordinates.
    fn to_screen(&self, rect: text_input_client::Rect) -> Rect {
        let mut origin = POINT { x: 0, y: 0 };
        // SAFETY: `origin` is a valid `POINT`.
        unsafe { ClientToScreen(self.hwnd, &mut origin) };
        Rect {
            X: (rect.x0 + origin.x as f64) as f32,
            Y: (rect.y0 + origin.y as f64) as f32,
            Width: (rect.x1 - rect.x0) as f32,
            Height: (rect.y1 - rect.y0) as f32,
        }
    }

    fn surface_rect(&self) -> text_input_client::Rect {
        let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: `rect` is a valid `RECT`.
        unsafe { GetClientRect(self.hwnd, &mut rect) };
        text_input_client::Rect::new(0.0, 0.0, rect.right as f64, rect.bottom as f64)
    }

    fn register(&self, runner: &Rc<EventLoopRunner>, window: WindowId) -> Result<()> {
        let id = self.id;

        /// An event handler that runs `$body` on the window's document, if the handler is free.
        macro_rules! handler {
            (|$this:ident, $client:ident $(, $args:ident: $ty:ty)?| $body:expr) => {{
                let runner = ThreadBound::new(Rc::downgrade(runner));
                TypedEventHandler::new(move |_, _args $(: Ref<'_, $ty>)?| -> Result<()> {
                    let Some(runner) = Weak::upgrade(runner.get()) else {
                        return Ok(());
                    };
                    $(let $args = _args.ok()?;)?
                    let result = runner.with_text_input(window, |$this, $client| -> Result<()> {
                        if $this.id != id {
                            return Ok(());
                        }
                        let result = $body;
                        // These are the system's own changes, so it is not told of them.
                        runner.text_input().discard_updates(window);
                        result
                    });
                    result.unwrap_or(Ok(()))
                })
            }};
        }

        let context = &self.context;

        context.TextRequested(&handler!(
            |_this, client, args: CoreTextTextRequestedEventArgs| {
                let request = args.Request()?;
                let range = byte_range(client, request.Range()?);
                request.SetText(&HSTRING::from(&*client.text(range)))
            }
        ))?;

        context.SelectionRequested(&handler!(
            |_this, client, args: CoreTextSelectionRequestedEventArgs| {
                let selection = utf16_range(client, client.selection().range());
                args.Request()?.SetSelection(selection)
            }
        ))?;

        context.TextUpdating(&{
            let runner = ThreadBound::new(Rc::downgrade(runner));
            TypedEventHandler::new(
                move |_, args: Ref<'_, CoreTextTextUpdatingEventArgs>| -> Result<()> {
                    let args = args.ok()?;
                    let updated = Weak::upgrade(runner.get()).and_then(|runner| {
                        runner.with_text_input(window, |this, client| -> Result<()> {
                            if this.id != id {
                                return Err(Error::empty());
                            }
                            let range = args.Range()?;
                            let ended = runner.text_input().ended.borrow_mut().remove(&window);
                            if ended == Some((range.StartCaretPosition, range.EndCaretPosition))
                                && args.Text()?.is_empty()
                            {
                                return Err(Error::empty());
                            }
                            if !this.has_keyboard_focus() {
                                // An input method may delete what it is composing when the focus
                                // leaves, where the user expects the text to stay.
                                this.abandoned.set(true);
                                client.finish_composition();
                                runner.text_input().discard_updates(window);
                                return Err(Error::empty());
                            }
                            this.text_updating(client, args)?;
                            this.note_composition(client);
                            runner.text_input().discard_updates(window);
                            Ok(())
                        })
                    });
                    // The document cannot be reached from within one of the application's
                    // callbacks.
                    args.SetResult(match updated {
                        Some(Ok(())) => CoreTextTextUpdatingResult::Succeeded,
                        _ => CoreTextTextUpdatingResult::Failed,
                    })
                },
            )
        })?;

        context.SelectionUpdating(&{
            let runner = ThreadBound::new(Rc::downgrade(runner));
            TypedEventHandler::new(
                move |_, args: Ref<'_, CoreTextSelectionUpdatingEventArgs>| -> Result<()> {
                    let args = args.ok()?;
                    let selection = args.Selection()?;
                    let updated = Weak::upgrade(runner.get()).and_then(|runner| {
                        runner.with_text_input(window, |this, client| {
                            if this.id != id || this.abandoned.get() {
                                return None;
                            }
                            let range = byte_range(client, selection);
                            client.set_selection(Selection::new(range.start, range.end));
                            runner.text_input().discard_updates(window);
                            Some(())
                        })?
                    });
                    args.SetResult(match updated {
                        Some(()) => CoreTextSelectionUpdatingResult::Succeeded,
                        None => CoreTextSelectionUpdatingResult::Failed,
                    })
                },
            )
        })?;

        context.LayoutRequested(&handler!(
            |this, client, args: CoreTextLayoutRequestedEventArgs| {
                let request = args.Request()?;
                let range = byte_range(client, request.Range()?);
                let control = client.bounds().unwrap_or_else(|| this.surface_rect());
                let text = client.rect_for_range(range).unwrap_or(control);
                let bounds = request.LayoutBounds()?;
                bounds.SetTextBounds(this.to_screen(text))?;
                bounds.SetControlBounds(this.to_screen(control))
            }
        ))?;

        context.FormatUpdating(&handler!(
            |this, client, args: CoreTextFormatUpdatingEventArgs| {
                // The input method styles the clauses of what it is composing. That is the
                // only way it says that text which is already in the document is being
                // composed, as happens when it reconverts.
                if this.composing.get() {
                    let range = byte_range(client, args.Range()?);
                    let composition = match client.composition() {
                        Some(old) => old.start.min(range.start)..old.end.max(range.end),
                        None => range,
                    };
                    client.set_composition(Some(composition));
                    this.note_composition(client);
                }
                Ok(())
            }
        ))?;

        // These two are recorded even when the handler is in use. `poll` brings the document in
        // line when it next has it.
        macro_rules! composition {
            ($composing:literal) => {{
                let composing = $composing;
                let runner = ThreadBound::new(Rc::downgrade(runner));
                TypedEventHandler::new(move |_, _| -> Result<()> {
                    if let Some(runner) = Weak::upgrade(runner.get())
                        && let Some(this) = runner.text_input().context(window)
                        && this.id == id
                    {
                        this.composing.set(composing);
                        if let Some(ended) = this.composition.take() {
                            runner.text_input().ended.borrow_mut().insert(window, ended);
                        }
                        if !composing {
                            runner.with_text_input(window, |_, client| {
                                client.finish_composition();
                                runner.text_input().discard_updates(window);
                            });
                        }
                    }
                    Ok(())
                })
            }};
        }
        context.CompositionStarted(&composition!(true))?;
        context.CompositionCompleted(&composition!(false))?;

        Ok(())
    }

    /// The input method replaces part of the document.
    fn text_updating(
        &self,
        client: &mut dyn TextInputClient,
        args: &CoreTextTextUpdatingEventArgs,
    ) -> Result<()> {
        let range16 = args.Range()?;
        let text = args.Text()?.to_string_lossy();
        let new_selection = args.NewSelection()?;

        let range = byte_range(client, range16);
        let removed16 = client.utf16_len(range.clone());
        let inserted16 = text.encode_utf16().count();
        let composition = self.composing.get().then(|| match client.composition() {
            Some(old) => {
                let start = old.start.min(range.start);
                let end = old.end.max(range.end) - (range.end - range.start) + text.len();
                start..end
            },
            None => range.start..range.start + text.len(),
        });

        client.begin_batch();
        client.replace(range, &text);
        if let Some(composition) = composition {
            client.set_composition(Some(composition));
        }
        let selection = byte_range(client, new_selection);
        client.set_selection(Selection::new(selection.start, selection.end));
        client.end_batch();

        self.len_utf16.set(self.len_utf16.get().saturating_sub(removed16) + inserted16);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::merge_edits;

    /// Apply an edit to a string.
    fn apply(text: &str, (range, new_len): (std::ops::Range<usize>, usize), fill: char) -> String {
        let mut text = text.to_owned();
        text.replace_range(range, &fill.to_string().repeat(new_len));
        text
    }

    #[test]
    fn merged_edit_covers_both() {
        let old = "0123456789";
        let edits = [(2..4, 1), (0..1, 3), (5..9, 0), (10..10, 2), (3..3, 0), (1..8, 2)];
        for first in &edits {
            let mid = apply(old, first.clone(), 'a');
            for second in edits.clone() {
                if second.0.end > mid.len() {
                    continue;
                }
                let new = apply(&mid, second.clone(), 'b');
                let (range, new_len) = merge_edits(first.clone(), second);
                // What is outside the merged edit is the same text.
                assert_eq!(old[..range.start], new[..range.start]);
                assert_eq!(old[range.end..], new[range.start + new_len..]);
                assert_eq!(old.len() - range.len() + new_len, new.len());
            }
        }
    }
}
