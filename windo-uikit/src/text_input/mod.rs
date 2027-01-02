//! `UITextInput` on the text input document of an [`ApplicationHandler`].
//!
//! While the handler returns a document for a window, a [`WinitTextInput`] is the first
//! responder instead of the window's [`WinitView`]. The system's text input reads and edits the
//! document through it, synchronously, between the handler's callbacks.
//!
//! Text positions are carets in the document, in UTF-8 byte offsets, wrapped in `UITextPosition`
//! and `UITextRange` subclasses that only this module creates. They know the revision of the text
//! that they are for, so that an edit of a range that is out of date is not made. UIKit counts in
//! UTF-16 code units, so offsets it gives are converted.
//!
//! [`ApplicationHandler`]: windo_core::application::ApplicationHandler

#![allow(clippy::unnecessary_cast)]

use std::cell::{Cell, OnceCell, RefCell};
use std::cmp::Ordering;
use std::ops::Range;

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSAttributedStringKey, NSComparisonResult, NSDictionary, NSInteger, NSObject, NSRange,
    NSString,
};
use objc2_ui_kit::{
    NSWritingDirection, UIKeyInput, UIKeyboardType, UIResponder, UIReturnKeyType,
    UITextAutocapitalizationType, UITextAutocorrectionType, UITextDirection, UITextGranularity,
    UITextInlinePredictionType, UITextInput, UITextInputDelegate, UITextInputStringTokenizer,
    UITextInputTokenizer, UITextInputTraits, UITextLayoutDirection, UITextPosition, UITextRange,
    UITextSelectionRect, UITextSmartDashesType, UITextSmartQuotesType, UITextSpellCheckingType,
    UITextStorageDirection, UIView,
};
use tracing::trace_span;
use windo_core::text_input::TextInputClient;
use windo_core::text_input::text_input_client::{
    Affinity, AutoCapitalize, Caret, EnterKeyType, Movement, Point, Purpose, RangeRect, Rect,
    Selection, TextAction, TextInputClientExt, TextInputTraits, adjust_offset, adjust_range,
};

use super::app_state;
use super::view::WinitView;

mod session;

use session::{Done, Outcome, SystemEdit};
pub(crate) use session::{Reports, TextInputChange, WindowTextInput};

/// A caret in the text that has a [`revision`](Reports::revision).
#[derive(Clone, Copy, Debug)]
struct Position {
    caret: Caret,
    revision: u64,
}

define_class!(
    /// A position in the document.
    #[unsafe(super(UITextPosition, NSObject))]
    #[name = "WindoTextPosition"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Position]
    #[derive(Debug)]
    struct WinitTextPosition;
);

impl WinitTextPosition {
    fn wrap(mtm: MainThreadMarker, position: Position) -> Retained<UITextPosition> {
        let this = mtm.alloc::<Self>().set_ivars(position);
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.into_super()
    }
}

define_class!(
    /// A range of the document, from the earlier position to the later one.
    #[unsafe(super(UITextRange, NSObject))]
    #[name = "WindoTextRange"]
    #[thread_kind = MainThreadOnly]
    #[ivars = (Position, Position)]
    #[derive(Debug)]
    struct WinitTextRange;

    /// This documentation attribute makes rustfmt work for some reason?
    impl WinitTextRange {
        #[unsafe(method(isEmpty))]
        fn is_empty(&self) -> bool {
            self.ivars().0.caret.offset == self.ivars().1.caret.offset
        }

        #[unsafe(method_id(start))]
        fn start(&self) -> Retained<UITextPosition> {
            WinitTextPosition::wrap(self.mtm(), self.ivars().0)
        }

        #[unsafe(method_id(end))]
        fn end(&self) -> Retained<UITextPosition> {
            WinitTextPosition::wrap(self.mtm(), self.ivars().1)
        }
    }
);

impl WinitTextRange {
    fn wrap(mtm: MainThreadMarker, a: Position, b: Position) -> Retained<UITextRange> {
        let ordered = match a.caret.offset.cmp(&b.caret.offset) {
            Ordering::Less => (a, b),
            Ordering::Greater => (b, a),
            // A caret, which is on one line even if only one of the two says so.
            Ordering::Equal if a.caret.affinity == Affinity::Upstream => (a, a),
            Ordering::Equal => (b, b),
        };
        let this = mtm.alloc::<Self>().set_ivars(ordered);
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
    #[name = "WindoTextSelectionRect"]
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

/// What a position that this module created wraps.
fn position_of(position: &UITextPosition) -> Position {
    position
        .downcast_ref::<WinitTextPosition>()
        .map_or(Position { caret: Caret::from(0), revision: 0 }, |position| *position.ivars())
}

fn caret_of(position: &UITextPosition) -> Caret {
    position_of(position).caret
}

fn offset_of(position: &UITextPosition) -> usize {
    caret_of(position).offset
}

/// The start and the end of a range that this module created.
fn positions_of(range: &UITextRange) -> (Position, Position) {
    (position_of(&range.start()), position_of(&range.end()))
}

fn range_of(range: &UITextRange) -> Range<usize> {
    let (start, end) = positions_of(range);
    start.caret.offset..end.caret.offset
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

define_class!(
    /// Finds the boundaries of lines in the document's layout. `UITextInputStringTokenizer` only
    /// sees the text, so it finds all others but leaves lines to its subclasses.
    #[unsafe(super(UITextInputStringTokenizer, NSObject))]
    #[name = "WindoTextInputTokenizer"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Weak<WinitTextInput>]
    #[derive(Debug)]
    struct WinitTokenizer;

    unsafe impl NSObjectProtocol for WinitTokenizer {}

    unsafe impl UITextInputTokenizer for WinitTokenizer {
        #[unsafe(method_id(rangeEnclosingPosition:withGranularity:inDirection:))]
        fn range_enclosing_position(
            &self,
            position: &UITextPosition,
            granularity: UITextGranularity,
            direction: UITextDirection,
        ) -> Option<Retained<UITextRange>> {
            if let Some(unit) = self.unit(position, granularity) {
                let input = self.ivars().load();
                input.map(|input| input.wrap_range(unit.start, unit.end))
            } else {
                unsafe {
                    msg_send![
                        super(self),
                        rangeEnclosingPosition: position,
                        withGranularity: granularity,
                        inDirection: direction,
                    ]
                }
            }
        }

        #[unsafe(method(isPosition:atBoundary:inDirection:))]
        fn is_position_at_boundary(
            &self,
            position: &UITextPosition,
            granularity: UITextGranularity,
            direction: UITextDirection,
        ) -> bool {
            if let Some(unit) = self.unit(position, granularity) {
                offset_of(position) == unit.boundary(direction).offset
            } else {
                unsafe {
                    msg_send![
                        super(self),
                        isPosition: position,
                        atBoundary: granularity,
                        inDirection: direction,
                    ]
                }
            }
        }

        #[unsafe(method_id(positionFromPosition:toBoundary:inDirection:))]
        fn position_to_boundary(
            &self,
            position: &UITextPosition,
            granularity: UITextGranularity,
            direction: UITextDirection,
        ) -> Option<Retained<UITextPosition>> {
            if let Some(unit) = self.unit(position, granularity) {
                self.ivars().load().map(|input| input.wrap(unit.boundary(direction)))
            } else {
                unsafe {
                    msg_send![
                        super(self),
                        positionFromPosition: position,
                        toBoundary: granularity,
                        inDirection: direction,
                    ]
                }
            }
        }

        #[unsafe(method(isPosition:withinTextUnit:inDirection:))]
        fn is_position_within_text_unit(
            &self,
            position: &UITextPosition,
            granularity: UITextGranularity,
            direction: UITextDirection,
        ) -> bool {
            if self.unit(position, granularity).is_some() {
                true
            } else {
                unsafe {
                    msg_send![
                        super(self),
                        isPosition: position,
                        withinTextUnit: granularity,
                        inDirection: direction,
                    ]
                }
            }
        }
    }
);

impl WinitTokenizer {
    fn new(mtm: MainThreadMarker, input: &WinitTextInput) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(Weak::from_retained(&input.retain()));
        // SAFETY: `input` implements `UITextInput`.
        unsafe { msg_send![super(this), initWithTextInput: input] }
    }

    /// The unit of text at `position`, if it is one that `UITextInputStringTokenizer` can't find.
    fn unit(&self, position: &UITextPosition, granularity: UITextGranularity) -> Option<TextUnit> {
        if granularity == UITextGranularity::Character {
            return None;
        }
        let caret = caret_of(position);
        self.ivars().load()?.read(|doc, _| {
            if granularity != UITextGranularity::Line {
                // Where the words are is part of the secret.
                let secret = doc.traits().is_secret();
                return secret.then(|| TextUnit {
                    start: Caret::from(0),
                    end: Caret::from(doc.len()),
                    rtl: false,
                });
            }
            let start = doc.offset_for_movement(caret, Movement::LineStart)?;
            let end = doc.offset_for_movement(caret, Movement::LineEnd)?;
            let mut rtl = None;
            doc.rects_for_range(start.offset..end.offset, &mut |rect| {
                rtl.get_or_insert(rect.rtl);
            });
            Some(TextUnit { start, end, rtl: rtl.unwrap_or(false) })
        })?
    }
}

/// A line or the like.
struct TextUnit {
    start: Caret,
    end: Caret,
    /// It starts at the right.
    rtl: bool,
}

impl TextUnit {
    /// The end that is towards `direction`, a `UITextStorageDirection` or a
    /// `UITextLayoutDirection`.
    fn boundary(&self, direction: UITextDirection) -> Caret {
        let forward = if direction == UITextLayoutDirection::Left.0 {
            self.rtl
        } else if direction == UITextLayoutDirection::Right.0 {
            !self.rtl
        } else {
            direction == UITextStorageDirection::Forward.0
                || direction == UITextLayoutDirection::Down.0
        };
        if forward { self.end } else { self.start }
    }
}

#[derive(Debug)]
pub(crate) struct WinitTextInputState {
    input_delegate: RefCell<Option<Weak<ProtocolObject<dyn UITextInputDelegate>>>>,
    tokenizer: OnceCell<Retained<WinitTokenizer>>,
    traits: RefCell<TextInputTraits>,
    /// Where the floating cursor (the space bar "trackpad") started, and where the caret was.
    floating_cursor: Cell<Option<(CGPoint, CGPoint)>>,
    /// The handler has a document, so this is to stay first responder.
    active: Cell<bool>,
    /// The system is being told that the document it edits is not there any more.
    leaving: Cell<bool>,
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
    #[name = "WindoTextInput"]
    #[ivars = WinitTextInputState]
    #[derive(Debug)]
    pub(crate) struct WinitTextInput;

    /// This documentation attribute makes rustfmt work for some reason?
    impl WinitTextInput {
        #[unsafe(method(selectAll:))]
        fn select_all(&self, _sender: Option<&AnyObject>) {
            let _entered = trace_span!("selectAll:").entered();
            // The system is told of it like of any other change, since it does not expect one.
            let _ = self.read(|doc, _| doc.perform_action(TextAction::SelectAll));
        }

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
            self.ivars().traits.borrow().is_secret()
        }
    }

    unsafe impl UIKeyInput for WinitTextInput {
        #[unsafe(method(hasText))]
        fn has_text(&self) -> bool {
            let _entered = trace_span!("hasText").entered();
            self.read(|doc, _| !doc.is_empty()).unwrap_or(false)
        }

        #[unsafe(method(insertText:))]
        fn insert_text(&self, text: &NSString) {
            let _entered = trace_span!("insertText:").entered();
            let string = text.to_string();
            let outcome = match &*string {
                "\n" | "\r" => self.perform(1, |doc| {
                    let traits = doc.traits();
                    if traits.multiline {
                        TextAction::InsertLineBreak
                    } else {
                        TextAction::Submit(traits.enter_key)
                    }
                }),
                "\t" => self.perform(1, |_| TextAction::InsertTab),
                _ => self.edit(SystemEdit {
                    revision: None,
                    composing: Some(false),
                    apply: Box::new(move |doc| Done::Edit(doc.commit_text(&string))),
                }),
            };
            // What the document did not take is a key press for the application.
            if outcome == Outcome::Unhandled
                && let Some(view) = self.view()
            {
                view.handle_insert_text(text);
            }
        }

        #[unsafe(method(deleteBackward))]
        fn delete_backward(&self) {
            let _entered = trace_span!("deleteBackward").entered();
            let outcome = self.perform(0, |_| TextAction::Delete(Movement::Backward));
            if outcome == Outcome::Unhandled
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
            self.read(|doc, _| {
                if doc.traits().is_secret() {
                    NSString::new()
                } else {
                    NSString::from_str(&doc.text(range))
                }
            })
        }

        #[unsafe(method(replaceRange:withText:))]
        fn replace_range_with_text(&self, range: &UITextRange, text: &NSString) {
            let _entered = trace_span!("replaceRange:withText:").entered();
            let revision = oldest_revision(range);
            let range = range_of(range);
            let text = text.to_string();
            self.edit(SystemEdit {
                revision: Some(revision),
                composing: None,
                // The caret stays where it is in the text around the range.
                apply: Box::new(move |doc| {
                    let old = doc.selection();
                    let adjust = |offset| adjust_offset(offset, &range, text.len());
                    let selection = Selection::new(adjust(old.anchor), adjust(old.focus));
                    let composition = doc
                        .composition()
                        .map(|composition| adjust_range(&composition, &range, text.len()))
                        .filter(|composition| !composition.is_empty());
                    Done::Edit(doc.edit(range, &text, selection, composition))
                }),
            });
        }

        #[unsafe(method_id(selectedTextRange))]
        fn selected_text_range(&self) -> Option<Retained<UITextRange>> {
            let _entered = trace_span!("selectedTextRange").entered();
            let selection = self.read(|doc, _| doc.selection());
            selection.map(|selection| {
                self.wrap_range(Caret::from(selection.anchor), selection.focus_caret())
            })
        }

        #[unsafe(method(setSelectedTextRange:))]
        fn set_selected_text_range(&self, range: Option<&UITextRange>) {
            let _entered = trace_span!("setSelectedTextRange:").entered();
            let Some(range) = range else {
                return;
            };
            let (start, end) = positions_of(range);
            let (start, end) = (start.caret, end.caret);
            self.edit(SystemEdit {
                revision: Some(oldest_revision(range)),
                composing: None,
                apply: Box::new(move |doc| {
                    let old = doc.selection();
                    // A `UITextRange` has no direction. The end that did not move is the anchor.
                    let backward = start.offset < end.offset
                        && end.offset == old.end()
                        && (start.offset != old.start() || old.focus < old.anchor);
                    let (anchor, focus) =
                        if backward { (end.offset, start) } else { (start.offset, end) };
                    if focus.affinity == Affinity::Upstream {
                        // The end of a line, which the document or the tokenizer gave out.
                        doc.set_selection(Selection::to_caret(anchor, focus));
                    } else {
                        doc.set_selection_offsets(anchor, focus.offset);
                    }
                    Done::Selected { anchor, focus: focus.offset }
                }),
            });
        }

        #[unsafe(method_id(markedTextRange))]
        fn marked_text_range(&self) -> Option<Retained<UITextRange>> {
            let _entered = trace_span!("markedTextRange").entered();
            let range = self.read(|doc, _| doc.composition()).flatten();
            range.map(|range| self.wrap_range(range.start.into(), range.end.into()))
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
                ..utf16_to_byte(
                    &text,
                    selected_range.location.saturating_add(selected_range.length),
                );
            self.edit(SystemEdit {
                revision: None,
                composing: Some(!text.is_empty()),
                apply: Box::new(move |doc| {
                    if text.is_empty() && doc.composition().is_none() {
                        // There is nothing to remove but the selection, which is to stay.
                        return Done::Nothing;
                    }
                    Done::Edit(doc.set_composing_text(&text, Some(cursor)))
                }),
            });
        }

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            let _entered = trace_span!("unmarkText").entered();
            self.edit(SystemEdit {
                revision: None,
                composing: Some(false),
                apply: Box::new(|doc| Done::Edit(doc.finish_composition())),
            });
        }

        #[unsafe(method_id(beginningOfDocument))]
        fn beginning_of_document(&self) -> Retained<UITextPosition> {
            self.wrap(Caret::from(0))
        }

        #[unsafe(method_id(endOfDocument))]
        fn end_of_document(&self) -> Retained<UITextPosition> {
            let _entered = trace_span!("endOfDocument").entered();
            self.wrap(Caret::from(self.read(|doc, _| doc.len()).unwrap_or(0)))
        }

        #[unsafe(method_id(textRangeFromPosition:toPosition:))]
        fn text_range_from_position(
            &self,
            from: &UITextPosition,
            to: &UITextPosition,
        ) -> Option<Retained<UITextRange>> {
            Some(WinitTextRange::wrap(self.mtm(), position_of(from), position_of(to)))
        }

        #[unsafe(method_id(positionFromPosition:offset:))]
        fn position_from_position(
            &self,
            position: &UITextPosition,
            offset: NSInteger,
        ) -> Option<Retained<UITextPosition>> {
            let _entered = trace_span!("positionFromPosition:offset:").entered();
            let from = offset_of(position);
            let target = self.read(|doc, reports| {
                let target = reports.to_utf16(doc, from).checked_add_signed(offset)?;
                let offset = reports.to_utf8(doc, target);
                // It is past the end of the document if it was clamped there.
                (offset < doc.len() || reports.to_utf16(doc, offset) == target).then_some(offset)
            });
            target.flatten().map(|target| self.wrap(Caret::from(target)))
        }

        #[unsafe(method_id(positionFromPosition:inDirection:offset:))]
        fn position_from_position_in_direction(
            &self,
            position: &UITextPosition,
            direction: UITextLayoutDirection,
            offset: NSInteger,
        ) -> Option<Retained<UITextPosition>> {
            let _entered = trace_span!("positionFromPosition:inDirection:offset:").entered();
            let from = caret_of(position);
            let direction = if offset < 0 { opposite(direction) } else { direction };
            let target = self.read(|doc, _| {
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
            target.map(|target| self.wrap(target))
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
            self.read(|doc, reports| {
                let from = reports.to_utf16(doc, from);
                reports.to_utf16(doc, to) as NSInteger - from as NSInteger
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
            let tokenizer =
                self.ivars().tokenizer.get_or_init(|| WinitTokenizer::new(self.mtm(), self));
            ProtocolObject::from_retained(tokenizer.clone())
        }

        #[unsafe(method_id(positionWithinRange:farthestInDirection:))]
        fn position_within_range_farthest(
            &self,
            range: &UITextRange,
            direction: UITextLayoutDirection,
        ) -> Option<Retained<UITextPosition>> {
            Some(match direction {
                UITextLayoutDirection::Left | UITextLayoutDirection::Up => range.start(),
                _ => range.end(),
            })
        }

        #[unsafe(method_id(characterRangeByExtendingPosition:inDirection:))]
        fn character_range_by_extending_position(
            &self,
            position: &UITextPosition,
            direction: UITextLayoutDirection,
        ) -> Option<Retained<UITextRange>> {
            let _entered = trace_span!("characterRangeByExtendingPosition:inDirection:").entered();
            let from = caret_of(position);
            let to = self.read(|doc, _| match direction {
                UITextLayoutDirection::Left => {
                    doc.offset_for_movement(from, Movement::LineStart).unwrap_or_default()
                },
                UITextLayoutDirection::Right => doc
                    .offset_for_movement(from, Movement::LineEnd)
                    .unwrap_or_else(|| doc.len().into()),
                UITextLayoutDirection::Up => Caret::from(0),
                _ => doc.len().into(),
            });
            to.map(|to| self.wrap_range(from, to))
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
            let (start, end) = positions_of(range);
            let rect = self.read(|doc, _| {
                if start.caret.offset == end.caret.offset {
                    return doc.caret_rect(end.caret);
                }
                let mut rects = Vec::new();
                doc.rects_for_range(start.caret.offset..end.caret.offset, &mut |rect| {
                    rects.push(rect);
                });
                join_first_line(&rects)
            });
            self.rect_to_points(rect.flatten())
        }

        #[unsafe(method(caretRectForPosition:))]
        fn caret_rect_for_position(&self, position: &UITextPosition) -> CGRect {
            let _entered = trace_span!("caretRectForPosition:").entered();
            let caret = caret_of(position);
            let rect = self.read(|doc, _| doc.caret_rect(caret));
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
            let _ = self.read(|doc, _| {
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
            let caret = self.read(|doc, _| doc.hit_test(point)).flatten();
            caret.map(|caret| self.wrap(caret))
        }

        #[unsafe(method_id(closestPositionToPoint:withinRange:))]
        fn closest_position_to_point_within_range(
            &self,
            point: CGPoint,
            range: &UITextRange,
        ) -> Option<Retained<UITextPosition>> {
            let _entered = trace_span!("closestPositionToPoint:withinRange:").entered();
            let point = self.point_to_physical(point);
            let caret = self.read(|doc, _| doc.hit_test(point)).flatten();
            let within = range_of(range);
            caret.map(|caret| {
                if caret.offset < within.start {
                    range.start()
                } else if caret.offset > within.end {
                    range.end()
                } else {
                    self.wrap(caret)
                }
            })
        }

        #[unsafe(method_id(characterRangeAtPoint:))]
        fn character_range_at_point(&self, point: CGPoint) -> Option<Retained<UITextRange>> {
            let _entered = trace_span!("characterRangeAtPoint:").entered();
            let point = self.point_to_physical(point);
            let range = self.read(|doc, _| {
                // The closest caret is after the character when the point is in its second half.
                let caret = doc.hit_test(point)?;
                if let Some(previous) = doc.offset_for_movement(caret, Movement::Backward)
                    && previous.offset < caret.offset
                    && (caret.offset == doc.len()
                        || doc
                            .rect_for_range(previous.offset..caret.offset)
                            .is_some_and(|rect| rect.contains(point)))
                {
                    return Some((previous, caret));
                }
                let end = doc
                    .offset_for_movement(caret, Movement::Forward)
                    .unwrap_or_else(|| doc.offset_by_utf16(caret.offset, 1).into());
                Some((caret, end))
            });
            range.flatten().map(|(start, end)| self.wrap_range(start, end))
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
            let caret = self.read(|doc, _| doc.caret_rect(doc.selection().focus_caret()));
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
            self.edit(SystemEdit {
                revision: None,
                composing: None,
                apply: Box::new(move |doc| {
                    let Some(caret) = doc.hit_test(target) else {
                        return Done::Nothing;
                    };
                    doc.set_selection(caret.into());
                    Done::Selected { anchor: caret.offset, focus: caret.offset }
                }),
            });
        }

        #[unsafe(method(endFloatingCursor))]
        fn end_floating_cursor(&self) {
            let _entered = trace_span!("endFloatingCursor").entered();
            if self.ivars().floating_cursor.take().is_some() {
                // The keyboard did not make these selection changes itself.
                self.notify(false, true);
            }
        }

        #[unsafe(method(isEditable))]
        fn is_editable(&self) -> bool {
            !self.ivars().traits.borrow().read_only
        }
    }
);

/// The revision of the text that `range` is surely right for.
fn oldest_revision(range: &UITextRange) -> u64 {
    let (start, end) = positions_of(range);
    start.revision.min(end.revision)
}

/// The bounds of the rectangles that are on the line of the first one. There are several where the
/// text changes direction.
fn join_first_line(rects: &[RangeRect]) -> Option<Rect> {
    let first = rects.first()?.rect;
    let on_line = |rect: &Rect| (first.y0..first.y1).contains(&((rect.y0 + rect.y1) / 2.0));
    rects.iter().map(|rect| rect.rect).take_while(on_line).reduce(|line, rect| line.union(rect))
}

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
            leaving: Cell::new(false),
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

    fn wrap(&self, caret: Caret) -> Retained<UITextPosition> {
        WinitTextPosition::wrap(self.mtm(), self.position(caret))
    }

    fn wrap_range(&self, a: Caret, b: Caret) -> Retained<UITextRange> {
        WinitTextRange::wrap(self.mtm(), self.position(a), self.position(b))
    }

    /// `caret` in the text as it is now.
    fn position(&self, caret: Caret) -> Position {
        let revision = self.view().map_or(0, |view| view.text_input().reports().revision());
        Position { caret, revision }
    }

    /// Run `callback` on the document.
    ///
    /// `None` if there is none, or if the handler is in use: the system asked for the document
    /// from within one of the application's callbacks.
    fn read<R>(&self, callback: impl FnOnce(&mut dyn TextInputClient, &Reports) -> R) -> Option<R> {
        let view = self.view()?;
        let text_input = view.text_input();
        app_state::try_handle(self.mtm(), |app| {
            text_input.with_client(app, |client| callback(client, text_input.reports()))
        })
        .flatten()
    }

    /// Let the system change the document. If the handler is in use this happens when the callback
    /// that is running returns.
    fn edit(&self, edit: SystemEdit) -> Outcome {
        let Some(view) = self.view().filter(|_| !self.ivars().leaving.get()) else {
            return Outcome::Refused;
        };
        let text_input = view.text_input();
        if app_state::handler_in_use(self.mtm()) {
            text_input.queue_edit(edit);
            return Outcome::Applied;
        }
        if text_input.switching() {
            return text_input.refuse();
        }
        app_state::try_handle(self.mtm(), |app| text_input.edit(app, edit))
            .unwrap_or(Outcome::Refused)
    }

    /// Let the document perform an action for a key that inserts `inserted` bytes, or deletes if
    /// that is 0.
    fn perform(
        &self,
        inserted: usize,
        action: impl FnOnce(&mut dyn TextInputClient) -> TextAction + 'static,
    ) -> Outcome {
        self.edit(SystemEdit {
            revision: None,
            composing: None,
            apply: Box::new(move |doc| {
                let (old_len, old_selection) = (doc.len(), doc.selection());
                let action = action(doc);
                let handled = doc.perform_action(action);
                Done::Action { handled, old_len, old_selection, inserted }
            }),
        })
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
        self.ivars().leaving.set(true);
        let _ = self.resignFirstResponder();
        self.ivars().leaving.set(false);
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
    pub(crate) fn set_traits(&self, traits: TextInputTraits) -> bool {
        self.ivars().traits.replace(traits.clone()) != traits
    }

    /// The document is another one: have the system start over, with the keyboard shown or not.
    pub(crate) fn restart(&self, show_keyboard: bool) {
        self.ivars().keyboard_hidden.set(!show_keyboard);
        self.ivars().floating_cursor.set(None);
        // What the system still does to the text it was composing is meant for the other document.
        self.ivars().leaving.set(true);
        self.notify(true, false);
        if self.isFirstResponder() {
            self.reloadInputViews();
        } else {
            let _ = self.becomeFirstResponder();
        }
        self.ivars().leaving.set(false);
    }

    /// Tell the system that the application changed the text or the selection.
    pub(crate) fn notify(&self, text: bool, selection: bool) {
        let delegate = self.ivars().input_delegate.borrow().as_ref().and_then(Weak::load);
        let Some(delegate) = delegate else {
            return;
        };
        let this: &ProtocolObject<dyn UITextInput> = ProtocolObject::from_ref(self);
        // The changes were already made, so "will" and "did" are all there is left to say.
        if text {
            delegate.textWillChange(Some(this));
            delegate.textDidChange(Some(this));
        } else if selection {
            delegate.selectionWillChange(Some(this));
            delegate.selectionDidChange(Some(this));
        }
    }

    /// Where a caret at `from` ends up one step in `direction`.
    fn step(
        &self,
        doc: &mut dyn TextInputClient,
        from: Caret,
        direction: UITextLayoutDirection,
    ) -> Caret {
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
            UITextLayoutDirection::Left => doc.offset_by_utf16(from.offset, -1).into(),
            UITextLayoutDirection::Right => doc.offset_by_utf16(from.offset, 1).into(),
            _ => {
                let Some(caret) = doc.caret_rect(from) else {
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
