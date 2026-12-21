//! `UITextInput` on the text input document of a [`windo_core::Handler`].
//!
//! While the handler returns a document for a window, a [`WinitTextInput`] is the first
//! responder instead of the window's [`WinitView`]. The system's text input reads and edits the
//! document through it, synchronously, between the handler's callbacks.
//!
//! Text positions are UTF-8 byte offsets into the document, wrapped in `UITextPosition` and
//! `UITextRange` subclasses that only this module creates. UIKit counts in UTF-16 code units, so
//! offsets it gives are converted with the document's own `utf16_len` and `offset_by_utf16`.

#![allow(clippy::unnecessary_cast)]

use std::cell::{Cell, OnceCell, RefCell};
use std::ops::Range;
use std::sync::Mutex;

use objc2::rc::{Retained, Weak};
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSAttributedStringKey, NSComparisonResult, NSDictionary, NSInteger, NSObject, NSRange,
    NSString,
};
use objc2_ui_kit::{
    NSWritingDirection, UIKeyInput, UIKeyboardType, UIResponder, UIReturnKeyType,
    UITextAutocapitalizationType, UITextAutocorrectionType, UITextInlinePredictionType,
    UITextInput, UITextInputDelegate, UITextInputStringTokenizer, UITextInputTokenizer,
    UITextInputTraits, UITextLayoutDirection, UITextPosition, UITextRange, UITextSelectionRect,
    UITextSmartDashesType, UITextSmartQuotesType, UITextSpellCheckingType, UITextStorageDirection,
    UIView,
};
use text_input_client::{
    AutoCapitalize, EnterKeyType, Movement, Point, Purpose, Rect, Selection, TextAction,
    TextInputClient, TextInputTraits, TextInputUpdate, UpdateQueue,
};
use tracing::{trace_span, warn};

use super::app_state;
use super::view::WinitView;

/// What a window was asked through `windo_core::Window` and its view has not acted on yet.
///
/// The window records here, from any thread; the view takes it after the handler callback that
/// is running, since the system's text input may call back into the document.
#[derive(Debug, Default)]
pub(crate) struct TextInputRequests {
    updates: UpdateQueue,
    /// The last of `show_keyboard` (`true`) and `hide_keyboard` (`false`).
    keyboard: Option<bool>,
}

impl TextInputRequests {
    pub(crate) fn send_update(requests: &Mutex<Self>, update: TextInputUpdate) {
        requests.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).updates.push(update);
    }

    pub(crate) fn set_keyboard(requests: &Mutex<Self>, show: bool) {
        requests.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).keyboard = Some(show);
    }

    /// Forget the updates: they report what the system itself did to the document.
    fn discard_updates(requests: &Mutex<Self>) {
        let mut requests = requests.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        while requests.updates.pop().is_some() {}
    }
}

/// What happened to a window's text input document during a handler callback.
#[derive(Clone, Debug, Default)]
pub(crate) struct TextInputChange {
    /// The handler has a document for the window.
    pub active: bool,
    /// The document's traits, if they have to be read again.
    pub traits: Option<TextInputTraits>,
    /// The application changed the text.
    pub text: bool,
    /// The application changed the selection or the layout.
    pub selection: bool,
    /// The application reported [`TextInputUpdate::Reset`].
    pub reset: bool,
    /// The application asked for the keyboard to be shown (`true`) or hidden (`false`).
    pub keyboard: Option<bool>,
}

impl TextInputChange {
    /// Take what the application asked of a window, whose document is `client`, since the last
    /// time. `None` if there is nothing for the view to do.
    pub(crate) fn take(
        requests: &Mutex<TextInputRequests>,
        client: Option<&mut dyn TextInputClient>,
        was_active: bool,
    ) -> Option<Self> {
        let requests =
            std::mem::take(&mut *requests.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        // Without a document there is nothing to update and no keyboard to show.
        let Some(client) = client else {
            return was_active.then(Self::default);
        };
        let mut change = Self { active: true, keyboard: requests.keyboard, ..Self::default() };
        let mut traits_changed = !was_active;
        let mut updates = requests.updates;
        while let Some(update) = updates.pop() {
            match update {
                TextInputUpdate::TextChanged { .. } => change.text = true,
                TextInputUpdate::SelectionChanged | TextInputUpdate::LayoutChanged => {
                    change.selection = true
                },
                TextInputUpdate::TraitsChanged => traits_changed = true,
                TextInputUpdate::Reset => change.reset = true,
                _ => change.text = true,
            }
        }
        change.traits = traits_changed.then(|| client.traits());
        Some(change)
    }
}

define_class!(
    /// A position in the document: a UTF-8 byte offset.
    #[unsafe(super(UITextPosition, NSObject))]
    #[name = "WinitTextPosition"]
    #[thread_kind = MainThreadOnly]
    #[ivars = usize]
    #[derive(Debug)]
    struct WinitTextPosition;
);

impl WinitTextPosition {
    fn wrap(mtm: MainThreadMarker, offset: usize) -> Retained<UITextPosition> {
        let this = mtm.alloc::<Self>().set_ivars(offset);
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.into_super()
    }
}

define_class!(
    /// A range of the document, in UTF-8 byte offsets.
    #[unsafe(super(UITextRange, NSObject))]
    #[name = "WinitTextRange"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Range<usize>]
    #[derive(Debug)]
    struct WinitTextRange;

    /// This documentation attribute makes rustfmt work for some reason?
    impl WinitTextRange {
        #[unsafe(method(isEmpty))]
        fn is_empty(&self) -> bool {
            self.ivars().is_empty()
        }

        #[unsafe(method_id(start))]
        fn start(&self) -> Retained<UITextPosition> {
            WinitTextPosition::wrap(self.mtm(), self.ivars().start)
        }

        #[unsafe(method_id(end))]
        fn end(&self) -> Retained<UITextPosition> {
            WinitTextPosition::wrap(self.mtm(), self.ivars().end)
        }
    }
);

impl WinitTextRange {
    fn wrap(mtm: MainThreadMarker, range: Range<usize>) -> Retained<UITextRange> {
        let range = range.start.min(range.end)..range.start.max(range.end);
        let this = mtm.alloc::<Self>().set_ivars(range);
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.into_super()
    }
}

#[derive(Debug)]
struct SelectionRect {
    rect: CGRect,
    rtl: bool,
    contains_start: bool,
    contains_end: bool,
}

define_class!(
    #[unsafe(super(UITextSelectionRect, NSObject))]
    #[name = "WinitTextSelectionRect"]
    #[thread_kind = MainThreadOnly]
    #[ivars = SelectionRect]
    #[derive(Debug)]
    struct WinitTextSelectionRect;

    /// This documentation attribute makes rustfmt work for some reason?
    impl WinitTextSelectionRect {
        #[unsafe(method(rect))]
        fn rect(&self) -> CGRect {
            self.ivars().rect
        }

        #[unsafe(method(writingDirection))]
        fn writing_direction(&self) -> NSWritingDirection {
            if self.ivars().rtl {
                NSWritingDirection::RightToLeft
            } else {
                NSWritingDirection::LeftToRight
            }
        }

        #[unsafe(method(containsStart))]
        fn contains_start(&self) -> bool {
            self.ivars().contains_start
        }

        #[unsafe(method(containsEnd))]
        fn contains_end(&self) -> bool {
            self.ivars().contains_end
        }

        #[unsafe(method(isVertical))]
        fn is_vertical(&self) -> bool {
            false
        }
    }
);

impl WinitTextSelectionRect {
    fn wrap(mtm: MainThreadMarker, rect: SelectionRect) -> Retained<UITextSelectionRect> {
        let this = mtm.alloc::<Self>().set_ivars(rect);
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.into_super()
    }
}

/// The offset wrapped by a position that this module created.
fn offset_of(position: &UITextPosition) -> usize {
    position.downcast_ref::<WinitTextPosition>().map_or(0, |position| *position.ivars())
}

/// The range wrapped by a range that this module created.
fn range_of(range: &UITextRange) -> Range<usize> {
    range.downcast_ref::<WinitTextRange>().map_or(0..0, |range| range.ivars().clone())
}

/// The byte offset of the UTF-16 offset `units` in `text`.
fn utf16_to_byte(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (index, c) in text.char_indices() {
        if seen >= units {
            return index;
        }
        seen += c.len_utf16();
    }
    text.len()
}

#[derive(Debug)]
pub(crate) struct WinitTextInputState {
    input_delegate: RefCell<Option<Weak<ProtocolObject<dyn UITextInputDelegate>>>>,
    tokenizer: OnceCell<Retained<UITextInputStringTokenizer>>,
    traits: RefCell<TextInputTraits>,
    /// Where the floating cursor (the space bar "trackpad") started, and where the caret was.
    floating_cursor: Cell<Option<(CGPoint, CGPoint)>>,
    /// The handler has a document, so this is to stay first responder.
    active: Cell<bool>,
    /// The on-screen keyboard is hidden while this is first responder.
    keyboard_hidden: Cell<bool>,
    /// What takes the place of the keyboard while it is hidden.
    empty_input_view: OnceCell<Retained<UIView>>,
}

define_class!(
    /// The responder that the system's text input talks to while a window has a document.
    ///
    /// It is an empty subview of the window's `WinitView`, which stays the view that the
    /// geometry is relative to.
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[name = "WinitTextInput"]
    #[ivars = WinitTextInputState]
    #[derive(Debug)]
    pub(crate) struct WinitTextInput;

    /// This documentation attribute makes rustfmt work for some reason?
    impl WinitTextInput {
        #[unsafe(method(canBecomeFirstResponder))]
        fn can_become_first_responder(&self) -> bool {
            true
        }

        /// The system resigns the first responder to dismiss the keyboard (the dismiss key of
        /// an iPad's keyboard). While there is a document only the keyboard goes away, so that
        /// a hardware keyboard keeps editing it.
        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            let _entered = trace_span!("resignFirstResponder").entered();
            if self.ivars().active.get() {
                self.hide_keyboard();
                false
            } else {
                unsafe { msg_send![super(self), resignFirstResponder] }
            }
        }

        /// An empty view instead of the keyboard is how UIKit lets a first responder go
        /// without one.
        #[unsafe(method_id(inputView))]
        fn input_view(&self) -> Option<Retained<UIView>> {
            self.ivars().keyboard_hidden.get().then(|| {
                let view = self.ivars().empty_input_view.get_or_init(|| {
                    let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0));
                    UIView::initWithFrame(self.mtm().alloc(), frame)
                });
                view.clone()
            })
        }
    }

    unsafe impl NSObjectProtocol for WinitTextInput {}

    unsafe impl UITextInputTraits for WinitTextInput {
        #[unsafe(method(autocapitalizationType))]
        fn autocapitalization_type(&self) -> UITextAutocapitalizationType {
            match self.ivars().traits.borrow().auto_capitalize {
                AutoCapitalize::None => UITextAutocapitalizationType::None,
                AutoCapitalize::Words => UITextAutocapitalizationType::Words,
                AutoCapitalize::Characters => UITextAutocapitalizationType::AllCharacters,
                _ => UITextAutocapitalizationType::Sentences,
            }
        }

        #[unsafe(method(autocorrectionType))]
        fn autocorrection_type(&self) -> UITextAutocorrectionType {
            if self.ivars().traits.borrow().auto_correct {
                UITextAutocorrectionType::Default
            } else {
                UITextAutocorrectionType::No
            }
        }

        #[unsafe(method(spellCheckingType))]
        fn spell_checking_type(&self) -> UITextSpellCheckingType {
            if self.ivars().traits.borrow().spell_check {
                UITextSpellCheckingType::Default
            } else {
                UITextSpellCheckingType::No
            }
        }

        #[unsafe(method(smartQuotesType))]
        fn smart_quotes_type(&self) -> UITextSmartQuotesType {
            if self.ivars().traits.borrow().auto_correct {
                UITextSmartQuotesType::Default
            } else {
                UITextSmartQuotesType::No
            }
        }

        #[unsafe(method(smartDashesType))]
        fn smart_dashes_type(&self) -> UITextSmartDashesType {
            if self.ivars().traits.borrow().auto_correct {
                UITextSmartDashesType::Default
            } else {
                UITextSmartDashesType::No
            }
        }

        #[unsafe(method(inlinePredictionType))]
        fn inline_prediction_type(&self) -> UITextInlinePredictionType {
            if self.ivars().traits.borrow().suggestions {
                UITextInlinePredictionType::Default
            } else {
                UITextInlinePredictionType::No
            }
        }

        #[unsafe(method(keyboardType))]
        fn keyboard_type(&self) -> UIKeyboardType {
            match self.ivars().traits.borrow().purpose {
                Purpose::Pin => UIKeyboardType::NumberPad,
                // The only numeric keyboard with a sign.
                Purpose::Number | Purpose::Date | Purpose::Time | Purpose::DateTime => {
                    UIKeyboardType::NumbersAndPunctuation
                },
                Purpose::Phone => UIKeyboardType::PhonePad,
                Purpose::Url => UIKeyboardType::URL,
                Purpose::Email => UIKeyboardType::EmailAddress,
                Purpose::Search => UIKeyboardType::WebSearch,
                Purpose::Terminal => UIKeyboardType::ASCIICapable,
                _ => UIKeyboardType::Default,
            }
        }

        #[unsafe(method(returnKeyType))]
        fn return_key_type(&self) -> UIReturnKeyType {
            match self.ivars().traits.borrow().enter_key {
                EnterKeyType::Done => UIReturnKeyType::Done,
                EnterKeyType::Go => UIReturnKeyType::Go,
                EnterKeyType::Next => UIReturnKeyType::Next,
                EnterKeyType::Search => UIReturnKeyType::Search,
                EnterKeyType::Send => UIReturnKeyType::Send,
                // There is no "previous" key.
                _ => UIReturnKeyType::Default,
            }
        }

        #[unsafe(method(isSecureTextEntry))]
        fn is_secure_text_entry(&self) -> bool {
            matches!(self.ivars().traits.borrow().purpose, Purpose::Password | Purpose::Pin)
        }
    }

    unsafe impl UIKeyInput for WinitTextInput {
        #[unsafe(method(hasText))]
        fn has_text(&self) -> bool {
            let _entered = trace_span!("hasText").entered();
            self.read(|doc| !doc.is_empty()).unwrap_or(false)
        }

        #[unsafe(method(insertText:))]
        fn insert_text(&self, text: &NSString) {
            let _entered = trace_span!("insertText:").entered();
            let string = text.to_string();
            let handled = self.edit(|doc| match &*string {
                "\n" | "\r" => {
                    let traits = doc.traits();
                    doc.perform_action(if traits.multiline {
                        TextAction::InsertLineBreak
                    } else {
                        TextAction::Submit(traits.enter_key)
                    })
                },
                "\t" => doc.perform_action(TextAction::InsertTab),
                _ => {
                    doc.commit_text(&string);
                    true
                },
            });
            // What the document did not take is a key press for the application.
            if handled == Some(false)
                && let Some(view) = self.view()
            {
                view.handle_insert_text(text);
            }
        }

        #[unsafe(method(deleteBackward))]
        fn delete_backward(&self) {
            let _entered = trace_span!("deleteBackward").entered();
            let handled =
                self.edit(|doc| doc.perform_action(TextAction::Delete(Movement::Backward)));
            if handled == Some(false)
                && let Some(view) = self.view()
            {
                view.handle_delete_backward();
            }
        }
    }

    unsafe impl UITextInput for WinitTextInput {
        #[unsafe(method_id(textInRange:))]
        fn text_in_range(&self, range: &UITextRange) -> Option<Retained<NSString>> {
            let _entered = trace_span!("textInRange:").entered();
            let range = range_of(range);
            self.read(|doc| NSString::from_str(&doc.text(range)))
        }

        #[unsafe(method(replaceRange:withText:))]
        fn replace_range_with_text(&self, range: &UITextRange, text: &NSString) {
            let _entered = trace_span!("replaceRange:withText:").entered();
            let range = range_of(range);
            let text = text.to_string();
            let _ = self.edit(|doc| doc.replace(range, &text));
        }

        #[unsafe(method_id(selectedTextRange))]
        fn selected_text_range(&self) -> Option<Retained<UITextRange>> {
            let _entered = trace_span!("selectedTextRange").entered();
            let range = self.read(|doc| doc.selection().range());
            range.map(|range| WinitTextRange::wrap(self.mtm(), range))
        }

        #[unsafe(method(setSelectedTextRange:))]
        fn set_selected_text_range(&self, range: Option<&UITextRange>) {
            let _entered = trace_span!("setSelectedTextRange:").entered();
            let Some(range) = range.map(range_of) else {
                return;
            };
            let _ = self.edit(|doc| {
                let old = doc.selection();
                if old.range() == range {
                    return;
                }
                // A `UITextRange` has no direction. The end that did not move is the anchor.
                let selection = if range.end == old.end() && range.start != old.start() {
                    Selection::new(range.end, range.start)
                } else {
                    Selection::new(range.start, range.end)
                };
                doc.set_selection(selection);
            });
        }

        #[unsafe(method_id(markedTextRange))]
        fn marked_text_range(&self) -> Option<Retained<UITextRange>> {
            let _entered = trace_span!("markedTextRange").entered();
            let range = self.read(|doc| doc.composition()).flatten();
            range.map(|range| WinitTextRange::wrap(self.mtm(), range))
        }

        #[unsafe(method_id(markedTextStyle))]
        fn marked_text_style(
            &self,
        ) -> Option<Retained<NSDictionary<NSAttributedStringKey, objc2::runtime::AnyObject>>>
        {
            None
        }

        #[unsafe(method(setMarkedTextStyle:))]
        fn set_marked_text_style(
            &self,
            _style: Option<&NSDictionary<NSAttributedStringKey, objc2::runtime::AnyObject>>,
        ) {
            // The application draws the text being composed.
        }

        #[unsafe(method(setMarkedText:selectedRange:))]
        fn set_marked_text(&self, text: Option<&NSString>, selected_range: NSRange) {
            let _entered = trace_span!("setMarkedText:selectedRange:").entered();
            let text = text.map(|text| text.to_string()).unwrap_or_default();
            // The selection is in UTF-16 code units, relative to the start of `text`.
            let cursor = utf16_to_byte(&text, selected_range.location)
                ..utf16_to_byte(&text, selected_range.location + selected_range.length);
            let _ = self.edit(|doc| doc.set_composing_text(&text, Some(cursor)));
        }

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            let _entered = trace_span!("unmarkText").entered();
            let _ = self.edit(|doc| doc.finish_composition());
        }

        #[unsafe(method_id(beginningOfDocument))]
        fn beginning_of_document(&self) -> Retained<UITextPosition> {
            WinitTextPosition::wrap(self.mtm(), 0)
        }

        #[unsafe(method_id(endOfDocument))]
        fn end_of_document(&self) -> Retained<UITextPosition> {
            let _entered = trace_span!("endOfDocument").entered();
            WinitTextPosition::wrap(self.mtm(), self.read(|doc| doc.len()).unwrap_or(0))
        }

        #[unsafe(method_id(textRangeFromPosition:toPosition:))]
        fn text_range_from_position(
            &self,
            from: &UITextPosition,
            to: &UITextPosition,
        ) -> Option<Retained<UITextRange>> {
            Some(WinitTextRange::wrap(self.mtm(), offset_of(from)..offset_of(to)))
        }

        #[unsafe(method_id(positionFromPosition:offset:))]
        fn position_from_position(
            &self,
            position: &UITextPosition,
            offset: NSInteger,
        ) -> Option<Retained<UITextPosition>> {
            let _entered = trace_span!("positionFromPosition:offset:").entered();
            let from = offset_of(position);
            let target = self.read(|doc| {
                let target = doc.offset_by_utf16(from, offset);
                let moved = if offset >= 0 {
                    doc.utf16_len(from..target) as isize
                } else {
                    -(doc.utf16_len(target..from) as isize)
                };
                // The offset is past an end of the document if it was clamped there.
                (moved == offset || (target != 0 && target != doc.len())).then_some(target)
            });
            target.flatten().map(|target| WinitTextPosition::wrap(self.mtm(), target))
        }

        #[unsafe(method_id(positionFromPosition:inDirection:offset:))]
        fn position_from_position_in_direction(
            &self,
            position: &UITextPosition,
            direction: UITextLayoutDirection,
            offset: NSInteger,
        ) -> Option<Retained<UITextPosition>> {
            let _entered = trace_span!("positionFromPosition:inDirection:offset:").entered();
            let from = offset_of(position);
            let direction = if offset < 0 { opposite(direction) } else { direction };
            let target = self.read(|doc| {
                let mut target = from;
                for _ in 0..offset.unsigned_abs() {
                    let next = self.step(doc, target, direction);
                    if next == target {
                        break;
                    }
                    target = next;
                }
                target
            });
            target.map(|target| WinitTextPosition::wrap(self.mtm(), target))
        }

        #[unsafe(method(comparePosition:toPosition:))]
        fn compare_position(
            &self,
            position: &UITextPosition,
            other: &UITextPosition,
        ) -> NSComparisonResult {
            offset_of(position).cmp(&offset_of(other)).into()
        }

        #[unsafe(method(offsetFromPosition:toPosition:))]
        fn offset_from_position(&self, from: &UITextPosition, to: &UITextPosition) -> NSInteger {
            let _entered = trace_span!("offsetFromPosition:toPosition:").entered();
            let (from, to) = (offset_of(from), offset_of(to));
            self.read(|doc| {
                if from <= to {
                    doc.utf16_len(from..to) as NSInteger
                } else {
                    -(doc.utf16_len(to..from) as NSInteger)
                }
            })
            .unwrap_or(0)
        }

        #[unsafe(method_id(inputDelegate))]
        fn input_delegate(&self) -> Option<Retained<ProtocolObject<dyn UITextInputDelegate>>> {
            self.ivars().input_delegate.borrow().as_ref().and_then(Weak::load)
        }

        #[unsafe(method(setInputDelegate:))]
        fn set_input_delegate(&self, delegate: Option<&ProtocolObject<dyn UITextInputDelegate>>) {
            *self.ivars().input_delegate.borrow_mut() = delegate.map(Weak::new);
        }

        #[unsafe(method_id(tokenizer))]
        fn tokenizer(&self) -> Retained<ProtocolObject<dyn UITextInputTokenizer>> {
            let tokenizer = self.ivars().tokenizer.get_or_init(|| {
                // SAFETY: `self` implements `UITextInput`.
                unsafe { UITextInputStringTokenizer::initWithTextInput(self.mtm().alloc(), self) }
            });
            ProtocolObject::from_retained(tokenizer.clone())
        }

        #[unsafe(method_id(positionWithinRange:farthestInDirection:))]
        fn position_within_range_farthest(
            &self,
            range: &UITextRange,
            direction: UITextLayoutDirection,
        ) -> Option<Retained<UITextPosition>> {
            let range = range_of(range);
            let offset = match direction {
                UITextLayoutDirection::Left | UITextLayoutDirection::Up => range.start,
                _ => range.end,
            };
            Some(WinitTextPosition::wrap(self.mtm(), offset))
        }

        #[unsafe(method_id(characterRangeByExtendingPosition:inDirection:))]
        fn character_range_by_extending_position(
            &self,
            position: &UITextPosition,
            direction: UITextLayoutDirection,
        ) -> Option<Retained<UITextRange>> {
            let _entered = trace_span!("characterRangeByExtendingPosition:inDirection:").entered();
            let from = offset_of(position);
            let range = self.read(|doc| match direction {
                UITextLayoutDirection::Left => {
                    doc.offset_for_movement(from, Movement::LineStart).unwrap_or(0)..from
                },
                UITextLayoutDirection::Right => {
                    from..doc.offset_for_movement(from, Movement::LineEnd).unwrap_or(doc.len())
                },
                UITextLayoutDirection::Up => 0..from,
                _ => from..doc.len(),
            });
            range.map(|range| WinitTextRange::wrap(self.mtm(), range))
        }

        #[unsafe(method(baseWritingDirectionForPosition:inDirection:))]
        fn base_writing_direction(
            &self,
            _position: &UITextPosition,
            _direction: UITextStorageDirection,
        ) -> NSWritingDirection {
            NSWritingDirection::Natural
        }

        #[unsafe(method(setBaseWritingDirection:forRange:))]
        fn set_base_writing_direction(
            &self,
            _writing_direction: NSWritingDirection,
            _range: &UITextRange,
        ) {
        }

        #[unsafe(method(firstRectForRange:))]
        fn first_rect_for_range(&self, range: &UITextRange) -> CGRect {
            let _entered = trace_span!("firstRectForRange:").entered();
            let range = range_of(range);
            let rect = self.read(|doc| {
                let mut first = None;
                doc.rects_for_range(range, &mut |rect| {
                    let _ = first.get_or_insert(rect.rect);
                });
                first
            });
            self.rect_to_points(rect.flatten())
        }

        #[unsafe(method(caretRectForPosition:))]
        fn caret_rect_for_position(&self, position: &UITextPosition) -> CGRect {
            let _entered = trace_span!("caretRectForPosition:").entered();
            let offset = offset_of(position);
            let rect = self.read(|doc| doc.rect_for_range(offset..offset));
            self.rect_to_points(rect.flatten())
        }

        #[unsafe(method_id(selectionRectsForRange:))]
        fn selection_rects_for_range(
            &self,
            range: &UITextRange,
        ) -> Retained<NSArray<UITextSelectionRect>> {
            let _entered = trace_span!("selectionRectsForRange:").entered();
            let range = range_of(range);
            let mut rects = Vec::new();
            let _ = self.read(|doc| {
                doc.rects_for_range(range.clone(), &mut |rect| rects.push(rect));
            });
            let mtm = self.mtm();
            let rects: Vec<_> = rects
                .into_iter()
                .map(|rect| {
                    WinitTextSelectionRect::wrap(mtm, SelectionRect {
                        rect: self.rect_to_points(Some(rect.rect)),
                        rtl: rect.rtl,
                        contains_start: rect.range.start == range.start,
                        contains_end: rect.range.end == range.end,
                    })
                })
                .collect();
            NSArray::from_retained_slice(&rects)
        }

        #[unsafe(method_id(closestPositionToPoint:))]
        fn closest_position_to_point(&self, point: CGPoint) -> Option<Retained<UITextPosition>> {
            let _entered = trace_span!("closestPositionToPoint:").entered();
            let point = self.point_to_physical(point);
            let offset = self.read(|doc| doc.hit_test(point)).flatten();
            offset.map(|offset| WinitTextPosition::wrap(self.mtm(), offset))
        }

        #[unsafe(method_id(closestPositionToPoint:withinRange:))]
        fn closest_position_to_point_within_range(
            &self,
            point: CGPoint,
            range: &UITextRange,
        ) -> Option<Retained<UITextPosition>> {
            let _entered = trace_span!("closestPositionToPoint:withinRange:").entered();
            let point = self.point_to_physical(point);
            let range = range_of(range);
            let offset = self.read(|doc| doc.hit_test(point)).flatten();
            offset.map(|offset| {
                WinitTextPosition::wrap(self.mtm(), offset.clamp(range.start, range.end))
            })
        }

        #[unsafe(method_id(characterRangeAtPoint:))]
        fn character_range_at_point(&self, point: CGPoint) -> Option<Retained<UITextRange>> {
            let _entered = trace_span!("characterRangeAtPoint:").entered();
            let point = self.point_to_physical(point);
            let range = self.read(|doc| {
                let start = doc.hit_test(point)?;
                let end = doc
                    .offset_for_movement(start, Movement::Forward)
                    .unwrap_or_else(|| doc.offset_by_utf16(start, 1));
                Some(start..end)
            });
            range.flatten().map(|range| WinitTextRange::wrap(self.mtm(), range))
        }

        #[unsafe(method_id(textInputView))]
        fn text_input_view(&self) -> Retained<UIView> {
            match self.view() {
                Some(view) => view.into_super(),
                None => self.retain().into_super(),
            }
        }

        #[unsafe(method(beginFloatingCursorAtPoint:))]
        fn begin_floating_cursor(&self, point: CGPoint) {
            let _entered = trace_span!("beginFloatingCursorAtPoint:").entered();
            let caret = self.read(|doc| {
                let focus = doc.selection().focus;
                doc.rect_for_range(focus..focus)
            });
            let caret = self.rect_to_points(caret.flatten());
            let center = CGPoint::new(
                caret.origin.x + caret.size.width / 2.0,
                caret.origin.y + caret.size.height / 2.0,
            );
            self.ivars().floating_cursor.set(Some((point, center)));
        }

        #[unsafe(method(updateFloatingCursorAtPoint:))]
        fn update_floating_cursor(&self, point: CGPoint) {
            let _entered = trace_span!("updateFloatingCursorAtPoint:").entered();
            let Some((start, caret)) = self.ivars().floating_cursor.get() else {
                return;
            };
            // The point is only meaningful relative to where the gesture started.
            let target = self.point_to_physical(CGPoint::new(
                caret.x + point.x - start.x,
                caret.y + point.y - start.y,
            ));
            let _ = self.edit(|doc| {
                if let Some(offset) = doc.hit_test(target) {
                    doc.set_selection(Selection::caret(offset));
                }
            });
        }

        #[unsafe(method(endFloatingCursor))]
        fn end_floating_cursor(&self) {
            let _entered = trace_span!("endFloatingCursor").entered();
            if self.ivars().floating_cursor.take().is_some() {
                // The keyboard did not make these selection changes itself.
                self.notify(&TextInputChange { selection: true, ..Default::default() });
            }
        }

        #[unsafe(method(isEditable))]
        fn is_editable(&self) -> bool {
            !self.ivars().traits.borrow().read_only
        }
    }
);

fn opposite(direction: UITextLayoutDirection) -> UITextLayoutDirection {
    match direction {
        UITextLayoutDirection::Left => UITextLayoutDirection::Right,
        UITextLayoutDirection::Right => UITextLayoutDirection::Left,
        UITextLayoutDirection::Up => UITextLayoutDirection::Down,
        _ => UITextLayoutDirection::Up,
    }
}

impl WinitTextInput {
    pub(crate) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(WinitTextInputState {
            input_delegate: RefCell::new(None),
            tokenizer: OnceCell::new(),
            traits: RefCell::new(TextInputTraits::default()),
            floating_cursor: Cell::new(None),
            active: Cell::new(false),
            keyboard_hidden: Cell::new(false),
            empty_input_view: OnceCell::new(),
        });
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0));
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    /// The view of the window whose document this edits.
    fn view(&self) -> Option<Retained<WinitView>> {
        self.superview()?.downcast().ok()
    }

    /// Run `callback` on the document.
    ///
    /// `None` if there is none, or if the handler is in use: the system asked for the document
    /// from within one of the application's callbacks.
    fn read<R>(&self, callback: impl FnOnce(&mut dyn TextInputClient) -> R) -> Option<R> {
        app_state::with_text_input(self.mtm(), self.view()?.id(), callback)
    }

    /// Like [`read`](Self::read), for changes made by the system.
    fn edit<R>(&self, callback: impl FnOnce(&mut dyn TextInputClient) -> R) -> Option<R> {
        let result = self.read(|doc| {
            let result = callback(doc);
            // The system knows what it did.
            if let Some(view) = self.view() {
                TextInputRequests::discard_updates(view.text_input_requests());
            }
            result
        });
        if result.is_none() {
            warn!("the text input document is not available, dropping an edit");
        }
        result
    }

    /// The handler has a document: take the system's text input, with the keyboard shown
    /// unless `show_keyboard` is `false`. Returns whether that worked.
    pub(crate) fn activate(&self, show_keyboard: bool) -> bool {
        self.ivars().keyboard_hidden.set(!show_keyboard);
        let active = self.becomeFirstResponder();
        self.ivars().active.set(active);
        active
    }

    /// The handler's document went away: give up the system's text input.
    pub(crate) fn deactivate(&self) {
        self.ivars().active.set(false);
        let _ = self.resignFirstResponder();
    }

    /// Show the on-screen keyboard, also after the system took it away.
    pub(crate) fn show_keyboard(&self) {
        let was_hidden = self.ivars().keyboard_hidden.replace(false);
        if !self.isFirstResponder() {
            let _ = self.becomeFirstResponder();
        } else if was_hidden {
            self.reloadInputViews();
        }
    }

    /// Hide the on-screen keyboard and stay first responder, so that the document remains the
    /// target of a hardware keyboard.
    pub(crate) fn hide_keyboard(&self) {
        if !self.ivars().keyboard_hidden.replace(true) && self.isFirstResponder() {
            self.reloadInputViews();
        }
    }

    /// Use the document's traits from now on.
    pub(crate) fn set_traits(&self, traits: TextInputTraits) {
        let changed = self.ivars().traits.replace(traits.clone()) != traits;
        if changed && self.isFirstResponder() {
            self.reloadInputViews();
        }
    }

    /// Tell the system what the application did to the document.
    pub(crate) fn notify(&self, change: &TextInputChange) {
        let delegate = self.ivars().input_delegate.borrow().as_ref().and_then(Weak::load);
        let Some(delegate) = delegate else {
            return;
        };
        let this: &ProtocolObject<dyn UITextInput> = ProtocolObject::from_ref(self);
        // The changes were already made, so "will" and "did" are all there is left to say.
        if change.text || change.reset {
            delegate.textWillChange(Some(this));
            delegate.textDidChange(Some(this));
        } else if change.selection {
            delegate.selectionWillChange(Some(this));
            delegate.selectionDidChange(Some(this));
        }
    }

    /// Where a caret at `from` ends up one step in `direction`.
    fn step(
        &self,
        doc: &mut dyn TextInputClient,
        from: usize,
        direction: UITextLayoutDirection,
    ) -> usize {
        let movement = match direction {
            UITextLayoutDirection::Left => Movement::Left,
            UITextLayoutDirection::Right => Movement::Right,
            UITextLayoutDirection::Up => Movement::Up,
            _ => Movement::Down,
        };
        if let Some(target) = doc.offset_for_movement(from, movement) {
            return target;
        }
        // The document cannot say, so assume left-to-right text and look a line away.
        match direction {
            UITextLayoutDirection::Left => doc.offset_by_utf16(from, -1),
            UITextLayoutDirection::Right => doc.offset_by_utf16(from, 1),
            _ => {
                let Some(caret) = doc.rect_for_range(from..from) else {
                    return from;
                };
                let y = if direction == UITextLayoutDirection::Up {
                    caret.y0 - caret.height() / 2.0
                } else {
                    caret.y1 + caret.height() / 2.0
                };
                doc.hit_test(Point::new(caret.x0, y)).unwrap_or(from)
            },
        }
    }

    /// The scale from the points of the view to the physical pixels of the document.
    fn scale(&self) -> CGFloat {
        self.view().map_or(1.0, |view| view.contentScaleFactor())
    }

    fn point_to_physical(&self, point: CGPoint) -> Point {
        let scale = self.scale();
        Point::new((point.x * scale) as f64, (point.y * scale) as f64)
    }

    fn rect_to_points(&self, rect: Option<Rect>) -> CGRect {
        let Some(rect) = rect else {
            return CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0));
        };
        let scale = self.scale() as f64;
        CGRect::new(
            CGPoint::new((rect.x0 / scale) as CGFloat, (rect.y0 / scale) as CGFloat),
            CGSize::new((rect.width() / scale) as CGFloat, (rect.height() / scale) as CGFloat),
        )
    }
}
