/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The composition of text with an input method of the platform: the composition events it fires, and the marked text,
//! which it edits by means of the InputEventsTarget that typing uses, so that observers see the same input events.
//! https://w3c.github.io/uievents/#events-compositionevents

use core::cell::{Cell, RefCell};

use std::rc::Rc;

use ak::unicode_utils::{is_utf16_high_surrogate, is_utf16_low_surrogate};
use ak::{Utf16String, Utf16StringUnits};
use libgc_api::{Trace, Visitor};

use crate::dom::bindings::main_thread_and_node;
use crate::dom::bindings::{InputType, OnMainThread};
use crate::dom::character_data::substring_of_data;
use crate::dom::dispatch::{
    PlatformInputEvent, UserInputEventType, create_beforeinput_event, create_composition_event, fire_user_input_event,
};
use crate::dom::document::is_fully_active;
use crate::dom::editability::is_editable_or_editing_host;
use crate::dom::element::as_element;
use crate::dom::element_core::{
    INPUT_TYPE_STATE_EMAIL, INPUT_TYPE_STATE_NUMBER, INPUT_TYPE_STATE_PASSWORD, INPUT_TYPE_STATE_SEARCH,
    INPUT_TYPE_STATE_TELEPHONE, INPUT_TYPE_STATE_URL,
};
use crate::dom::entry_node::EntryNode;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::is_before;
use crate::dom::range::{RelativeBoundaryPointPosition, position_of_boundary_point, text_between};
use crate::dom::strings::{equals_ignoring_ascii_case, units_equal, units_slice};
use crate::dom::text_cursor;
use crate::editing::algorithms::is_text;
use crate::editing::document_editing::{did_end_composition, editing_of, ensure_editing};
use crate::editing::exec_command::is_mutable;
use crate::editing::history::HeldNode;
use crate::editing::writing_suggestions::dismiss_suggestion;
use crate::html::focus::focused_area;
use crate::html::input_state::INPUT_FACT_HAS_SELECTABLE_TEXT;
use crate::html::key_input::{
    InputEventsTarget, InputEventsTargetKind, TargetRange, active_input_events_target, body_or_root,
    editing_follows_caret, is_text_entry_control,
};
use crate::html::presentational_hints::attribute;
use crate::html::{input_state, text_control};
use crate::selection::core::{BoundaryPoint, get_selection, selected_string};
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// The composition of text that goes on in a document, if any.
#[derive(Default)]
pub(crate) struct Composition {
    /// Whether a composition session has begun, that is, whether compositionstart was dispatched and not canceled.
    is_in_progress: Cell<bool>,
    // An insertion can fail, or insert identical text. Only a fresh record tells those apart after script runs.
    marked: RefCell<Option<Rc<MarkedText>>>,
    /// The most recent marked text: what compositionend reports as the final result when the input method finishes the
    /// composition without committing new text.
    last_marked_text: RefCell<Utf16String>,
}

impl Composition {
    /// Visits both containers of the marked text.
    ///
    /// # Safety
    ///
    /// As for [`Visitor::visit_owned_slots`].
    pub(crate) unsafe fn trace_owned_slots<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Tracing runs while the main thread, which alone writes the state, is stopped, and the main thread
        //         never allocates a cell while it borrows the state.
        let marked =
            unsafe { self.marked.try_borrow_unguarded() }.expect("the composition is not borrowed during a collection");
        if let Some(range) = marked {
            range.start.0.trace(visitor);
            range.end.0.trace(visitor);
        }
    }

    fn range(&self, main_thread: &MainThread<'_>) -> Option<(BoundaryPoint, BoundaryPoint)> {
        self.marked
            .borrow()
            .as_ref()
            .filter(|range| range.still_matches(main_thread))
            .map(|range| range.points())
    }

    fn follow_reformatted_text(
        &self,
        main_thread: &MainThread<'_>,
        document: NodeRef,
        previous: Option<&Rc<MarkedText>>,
    ) {
        let Some(range) = self.marked.borrow().clone() else {
            return;
        };
        if previous.is_some_and(|old| Rc::ptr_eq(old, &range)) {
            return;
        }
        let ((node, start), (end_node, end)) = range.points();
        if node != end_node {
            return;
        }
        let Some((caret_node, caret)) = cursor_position(main_thread, document) else {
            return;
        };
        if node != caret_node {
            return;
        }

        let data = node.read(main_thread).data().units();
        let original = range.inserted_into.as_units();
        let before = units_slice(data, 0, caret as usize);
        let inserted = range.inserted.as_units();
        let mut offset = start as usize;
        let keeps_text_before = units_equal(units_slice(before, 0, offset), units_slice(original, 0, offset));
        let keeps_length_after = data.len().checked_sub(caret as usize) == Some(original.len() - end as usize);
        if !keeps_text_before || !keeps_length_after {
            let Some(new_start) = before.len().checked_sub(inserted.len()) else {
                return;
            };
            offset = new_start;
            if !equals_ignoring_ascii_case(units_slice(before, offset, before.len()), inserted) {
                return;
            }
        }
        if offset < before.len()
            && (offset != start as usize || !units_equal(units_slice(before, offset, before.len()), inserted))
        {
            did_insert_composition_text(main_thread, (node, offset as u32), (node, caret));
        }
    }

    /// Drops every trace of the session, and answers its last marked text, if it had begun.
    fn take(&self) -> Option<Utf16String> {
        self.marked.take();
        let last_marked_text = self.last_marked_text.take();
        self.is_in_progress.replace(false).then_some(last_marked_text)
    }
}

/// Whether an input method is composing text in `document`.
pub(crate) fn is_composing(document: NodeRef) -> bool {
    editing_of(&document).is_some_and(|editing| editing.composition.is_in_progress.get())
}

/// See [`is_composing`], for the node document of `node`.
pub fn is_composing_in_document_of(cx: impl OnMainThread, node: &NodeCell) -> bool {
    let (_, node) = main_thread_and_node(cx, node);
    is_composing(node.document())
}

fn is_within(main_thread: &MainThread<'_>, point: BoundaryPoint, start: BoundaryPoint, end: BoundaryPoint) -> bool {
    let read = |(node, offset): BoundaryPoint| (node.read(main_thread), offset);
    let root = |(node, _): BoundaryPoint| node.read(main_thread).shadow_including_root();
    if root(point) != root(start) || root(point) != root(end) {
        return false;
    }
    position_of_boundary_point(read(point), read(start)) != RelativeBoundaryPointPosition::Before
        && position_of_boundary_point(read(point), read(end)) != RelativeBoundaryPointPosition::After
}

/// The position of the user's cursor in the focused area of `document`, which only a collapsed selection has.
fn cursor_position(main_thread: &MainThread<'_>, document: NodeRef) -> Option<BoundaryPoint> {
    text_cursor::cursor_position(main_thread, document).map(|position| (position.node, position.offset))
}

/// Whether `target` is what the user edits in `document`. Dispatching an event runs author script, which may move
/// focus, detach the editable, or navigate, so anything that edits through a target after a dispatch checks this first,
/// and abandons the composition when it no longer holds.
fn target_is_still(main_thread: &mut MainThread<'_>, document: NodeRef, target: InputEventsTarget) -> bool {
    is_fully_active(document) && active_input_events_target(main_thread, document, None) == Some(target)
}

/// Dispatches the composition event in `document`, and answers whether it was not canceled.
fn dispatch_composition_event(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    event_type: UserInputEventType,
    data: &Utf16String,
) -> bool {
    // https://w3c.github.io/uievents/#events-compositionevents
    if !is_fully_active(document) {
        return true;
    }

    // https://w3c.github.io/uievents/#event-type-compositionstart
    // Event.target: focused element processing the composition
    let target = focused_area(document).unwrap_or_else(|| body_or_root(document));

    // https://w3c.github.io/uievents/#dom-compositionevent-data
    // data holds the value of the characters generated by an input method.
    let event = create_composition_event(main_thread, target, event_type, data);
    fire_user_input_event(main_thread, event, target).not_canceled
}

/// Dispatches the beforeinput that precedes an insertion of an input method. Every such insertion needs one: neither
/// editing hosts nor text controls dispatch it themselves, as the editing command and the text control's value change
/// each fire only the matching input event.
fn dispatch_beforeinput(main_thread: &mut MayRunScript<'_>, document: NodeRef, text: &Utf16String) {
    // https://w3c.github.io/input-events/#event-order-during-composition
    // The beforeinput and input events:
    // - Have a targetRange that surrounds the active text passage of the composition
    // https://w3c.github.io/input-events/#dfn-target-ranges
    // If the editing host is a contenteditable node, the target ranges MUST represent the content that the event will
    // modify if it is not canceled. [..] Otherwise, the target ranges MUST be empty.
    let target_range = get_selection(document)
        .filter(|_| !focused_area(document).is_some_and(is_text_entry_control))
        .and_then(|selection| selection.points(main_thread))
        .map_or_else(TargetRange::none, |(start, end)| TargetRange::new(start, end));
    let event = PlatformInputEvent {
        input_type: InputType::InsertCompositionText,
        data: text.raw_identity(),
        has_data: true,
        is_composition: true,
        target_range,
    };
    let target = focused_area(document).unwrap_or_else(|| body_or_root(document));
    let event = create_beforeinput_event(main_thread, target, &event);
    fire_user_input_event(main_thread, event, target);
}

/// Ends the composition of `document`, whose final text is `final_text`, or else the marked text, which stays in place.
fn end(main_thread: &mut MayRunScript<'_>, document: NodeRef, final_text: Option<&Utf16String>) {
    // Only a session that actually began (and so dispatched compositionstart) ends with compositionend.
    // https://w3c.github.io/uievents/#events-compositionevents
    let Some(last_marked_text) = editing_of(&document).and_then(|editing| editing.composition.take()) else {
        return;
    };
    did_end_composition(document);

    // https://w3c.github.io/uievents/#event-type-compositionend
    // A user agent MUST dispatch this event when a text composition system completes or cancels the current composition
    // session, and the compositionend event MUST be dispatched after the control is updated.
    // https://w3c.github.io/uievents/#events-composition-input-events
    // Since there are no DOM updates associated with the compositionend event, beforeinput and input events should not
    // be sent at that time.
    // https://w3c.github.io/uievents/#event-type-compositionend
    // CompositionEvent.data: the string comprising the final result of the composition session
    // NB: When the input method finishes without committing new text, the marked text stays in place and is that final
    //     result.
    dispatch_composition_event(
        main_thread,
        document,
        UserInputEventType::CompositionEnd,
        final_text.unwrap_or(&last_marked_text),
    );
}

fn abandon(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    end(main_thread, document, Some(&Utf16String::default()));
}

struct MarkedText {
    start: (HeldNode, u32),
    end: (HeldNode, u32),
    inserted: Utf16String,
    inserted_into: Utf16String,
}

impl MarkedText {
    fn points(&self) -> (BoundaryPoint, BoundaryPoint) {
        ((self.start.0.node(), self.start.1), (self.end.0.node(), self.end.1))
    }

    fn still_matches(&self, main_thread: &MainThread<'_>) -> bool {
        let (start, end) = self.points();
        if !valid_points(main_thread, start, end) {
            return false;
        }
        if start.0 != end.0 {
            return text_across_nodes(main_thread, start, end) == self.inserted;
        }
        let units = start.0.read(main_thread).data().units();
        !splits_pair(units, start.1 as usize)
            && units_equal(
                units_slice(units, start.1 as usize, end.1 as usize),
                self.inserted.as_units(),
            )
    }
}

fn valid_points(main_thread: &MainThread<'_>, (node, start): BoundaryPoint, (end_node, end): BoundaryPoint) -> bool {
    node.is_connected()
        && end_node.is_connected()
        && start as usize <= node.read(main_thread).length()
        && end as usize <= end_node.read(main_thread).length()
        && if node == end_node {
            is_text(node) && start < end
        } else {
            node.root() == end_node.root() && is_before(node, end_node)
        }
}

fn text_across_nodes(main_thread: &MainThread<'_>, start: BoundaryPoint, end: BoundaryPoint) -> Utf16String {
    text_between((start.0.read(main_thread), start.1), (end.0.read(main_thread), end.1))
}

fn splits_pair(units: Utf16StringUnits<'_>, offset: usize) -> bool {
    offset > 0
        && offset < units.len()
        && is_utf16_high_surrogate(units.code_unit_at(offset - 1))
        && is_utf16_low_surrogate(units.code_unit_at(offset))
}

/// Drops the marked range on removal, even if script puts its containers back before the next update.
pub(crate) fn clear_detached_marked_text(document: NodeRef) {
    if let Some(editing) = editing_of(&document) {
        let marked = &editing.composition.marked;
        if marked
            .borrow()
            .as_ref()
            .is_some_and(|range| !range.start.0.node().is_connected() || !range.end.0.node().is_connected())
        {
            marked.take();
        }
    }
}

/// Records the actual insertion before the input event can move the caret or change the text.
/// Drops the record of the marked text, once an update has replaced it with nothing.
pub(crate) fn forget_marked_text(document: NodeRef) {
    if let Some(editing) = editing_of(&document) {
        editing.composition.marked.take();
    }
}

pub(crate) fn did_insert_composition_text(main_thread: &MainThread<'_>, start: BoundaryPoint, end: BoundaryPoint) {
    let document = start.0.document();
    let Some(editing) = editing_of(&document) else { return };
    let composition = &editing.composition;
    if !composition.is_in_progress.get() || !valid_points(main_thread, start, end) {
        return;
    }
    let (inserted, inserted_into) = if start.0 == end.0 {
        let data = start.0.read(main_thread).data();
        (
            substring_of_data(data, start.1 as usize, (end.1 - start.1) as usize),
            data.to_utf16_string(),
        )
    } else {
        let inserted = text_across_nodes(main_thread, start, end);
        // Paragraph breaks have no code unit in a range's string, and editing can turn spaces into non-breaking spaces.
        let requested = composition.last_marked_text.borrow();
        let requested = requested.as_units();
        let actual = inserted.as_units();
        let mut expected = (0..requested.len())
            .map(|i| requested.code_unit_at(i))
            .filter(|&ch| ch != 10);
        for i in 0..actual.len() {
            let Some(ch) = expected.next() else { return };
            let unit = actual.code_unit_at(i);
            if unit != ch && !(ch == 0x20 && unit == 0xa0) {
                return;
            }
        }
        if expected.next().is_some() {
            return;
        }
        (inserted, Utf16String::default())
    };
    composition.marked.replace(Some(Rc::new(MarkedText {
        start: (HeldNode::new(Some(start.0)), start.1),
        end: (HeldNode::new(Some(end.0)), end.1),
        inserted,
        inserted_into,
    })));
}

#[derive(Default)]
struct InputMethodSelection {
    node: Option<NodeRef>,
    value: Utf16String,
    cursor: usize,
    anchor: usize,
    gap: usize,
    omitted: usize,
}

impl InputMethodSelection {
    fn read(main_thread: &mut MainThread<'_>, document: NodeRef) -> Self {
        let mut result = Self::default();
        if let Some(control) = focused_area(document).filter(text_control::is_text_control) {
            let core = text_control::text_control_core(&control);
            result.node = text_control::text_node(&control);
            result.value = text_control::relevant_value(main_thread, control);
            result.cursor = core.selection_end() as usize;
            result.anchor = core.selection_start() as usize;
            if core.selection_direction.get() == text_control::SELECTION_DIRECTION_BACKWARD {
                core::mem::swap(&mut result.cursor, &mut result.anchor);
            }
        } else if let Some(selection) = get_selection(document)
            && let Some((node, cursor)) = selection.focus_point(main_thread)
            && is_text(node)
        {
            result.node = Some(node);
            result.value = node.read(main_thread).data().to_utf16_string();
            result.cursor = cursor as usize;
            result.anchor = selection
                .anchor_point(main_thread)
                .filter(|point| point.0 == node)
                .map_or(result.cursor, |point| point.1 as usize);
        }
        let length = result.value.as_units().len();
        result.cursor = result.cursor.min(length);
        result.anchor = result.anchor.min(length);
        if let Some((start, end)) = editing_of(&document).and_then(|editing| editing.composition.range(main_thread))
            && Some(end.0) == result.node
            && end.1 as usize <= length
            && (result.cursor != result.anchor || result.cursor == end.1 as usize)
        {
            result.gap = if start.0 == end.0 { start.1 as usize } else { 0 };
            result.omitted = end.1 as usize - result.gap;
        }
        result
    }

    fn surrounding_offset(&self, offset: usize) -> usize {
        offset - offset.saturating_sub(self.gap).min(self.omitted)
    }

    // A range starting at the gap starts after the preedit. One ending there ends before it.
    fn dom_start(&self, offset: usize) -> usize {
        if offset >= self.gap {
            offset + self.omitted
        } else {
            offset
        }
    }

    fn dom_end(&self, offset: usize) -> usize {
        if offset > self.gap {
            offset + self.omitted
        } else {
            offset
        }
    }

    fn splits_pair(&self, offset: usize) -> bool {
        let units = self.value.as_units();
        offset > 0
            && offset < units.len() - self.omitted
            && is_utf16_high_surrogate(units.code_unit_at(self.dom_start(offset - 1)))
            && is_utf16_low_surrogate(units.code_unit_at(self.dom_start(offset)))
    }

    fn window(&self, start: usize, end: usize) -> Utf16String {
        let units = self.value.as_units();
        Utf16String::from_units_concatenation([
            units_slice(units, start, end.min(self.gap)),
            units_slice(units, start.max(self.gap) + self.omitted, end + self.omitted),
        ])
    }
}

/// The kind of virtual keyboard an editable element asks for, as HTML::InputMode numbers them.
#[repr(u8)]
#[derive(Clone, Copy)]
enum InputMode {
    None,
    Text,
    Telephone,
    Url,
    Email,
    Numeric,
    Decimal,
    Search,
}

/// https://html.spec.whatwg.org/multipage/interaction.html#input-modalities:-the-inputmode-attribute
fn input_mode_of(main_thread: &MainThread<'_>, focused_area: NodeRef) -> InputMode {
    if !focused_area.class_id().is_a(NodeClassId::HTMLElement) {
        return InputMode::Text;
    }
    if let Some(input_mode) = attribute(as_element(main_thread, focused_area), ak::fly_string_raw!("inputmode")) {
        let keywords = [
            ("none", InputMode::None),
            ("text", InputMode::Text),
            ("tel", InputMode::Telephone),
            ("url", InputMode::Url),
            ("email", InputMode::Email),
            ("numeric", InputMode::Numeric),
            ("decimal", InputMode::Decimal),
            ("search", InputMode::Search),
        ];
        let input_mode = input_mode.units();
        if let Some((_, input_mode)) = keywords
            .into_iter()
            .find(|(keyword, _)| input_mode.eq_ignore_ascii_case(keyword))
        {
            return input_mode;
        }
    }

    // NB: An element without a valid inputmode gets the virtual keyboard its type suggests.
    if focused_area.class_id() != NodeClassId::HTMLInputElement {
        return InputMode::Text;
    }
    match input_state::type_state(focused_area) {
        INPUT_TYPE_STATE_TELEPHONE => InputMode::Telephone,
        INPUT_TYPE_STATE_URL => InputMode::Url,
        INPUT_TYPE_STATE_EMAIL => InputMode::Email,
        INPUT_TYPE_STATE_NUMBER => InputMode::Decimal,
        INPUT_TYPE_STATE_SEARCH => InputMode::Search,
        _ => InputMode::Text,
    }
}

/// What the input method of the platform needs to know of the focused area of a document. The caller adopts both
/// strings.
#[repr(C)]
pub struct InputMethodState {
    /// Whether the focused area takes text.
    is_enabled: bool,
    is_sensitive: bool,
    /// The HTML::InputMode of the focused area.
    input_mode: u8,
    /// The offset of the cursor in the committed text around it, in UTF-16 code units.
    cursor: i32,
    /// The offset of the other end of the selection.
    anchor: i32,
    /// The raw word of the text before the cursor.
    text_before_cursor: usize,
    /// The raw word of the text after the cursor.
    text_after_cursor: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_editing_input_method_state(document: EntryNode<'_>) -> InputMethodState {
    let (mut main_thread, document) = document.enter();
    let main_thread = &mut main_thread;
    let mut state = InputMethodState {
        is_enabled: false,
        is_sensitive: false,
        input_mode: InputMode::Text as u8,
        cursor: 0,
        anchor: 0,
        text_before_cursor: Utf16String::default().into_raw(),
        text_after_cursor: Utf16String::default().into_raw(),
    };
    let Some(focused_area) = focused_area(document) else {
        return state;
    };
    if text_control::is_text_control(&focused_area) {
        // NB: Of the input elements, only those that hold text to edit take text input. That includes the email and
        //     number fields, which have no selection API: They take text input with no surrounding text.
        state.is_enabled = !text_control::is_input_without(focused_area, INPUT_FACT_HAS_SELECTABLE_TEXT)
            && is_mutable(main_thread, focused_area);
        // NB: Password fields report no surrounding text and are marked as sensitive. Composition still works without
        //     surrounding text.
        state.is_sensitive = focused_area.class_id() == NodeClassId::HTMLInputElement
            && input_state::type_state(focused_area) == INPUT_TYPE_STATE_PASSWORD;
        if !state.is_sensitive && text_control::has_selection(focused_area) {
            read_surrounding_text(main_thread, document, &mut state);
        }
    } else if is_editable_or_editing_host(main_thread, focused_area) {
        // The focused area is contenteditable, or a document with designMode enabled. Qt answers Qt::ImEnabled from
        // this. While it's false, no composition begins: A dead key would be dropped before the engine ever saw it.
        state.is_enabled = true;
        read_surrounding_text(main_thread, document, &mut state);
    } else {
        return state;
    }
    state.input_mode = input_mode_of(main_thread, focused_area) as u8;
    state
}

/// Leaves the text around the cursor, without the preedit, in `state`.
fn read_surrounding_text(main_thread: &mut MainThread<'_>, document: NodeRef, state: &mut InputMethodState) {
    const LIMIT: usize = 1024;
    let selection = InputMethodSelection::read(main_thread, document);
    let length = selection.value.as_units().len() - selection.omitted;
    let cursor = selection.surrounding_offset(selection.cursor);
    let mut start = cursor.saturating_sub(LIMIT);
    let mut end = cursor.saturating_add(LIMIT).min(length);
    if selection.splits_pair(start) {
        start += 1;
    }
    if selection.splits_pair(end) {
        end -= 1;
    }
    state.cursor = i32::try_from(cursor).unwrap_or(i32::MAX);
    state.anchor = i32::try_from(selection.surrounding_offset(selection.anchor)).unwrap_or(i32::MAX);
    state.text_before_cursor = selection.window(start, cursor).into_raw();
    state.text_after_cursor = selection.window(cursor, end).into_raw();
}

/// Replaces the marked text of `document`, which begins a composition where none goes on, with `text`.
fn replace_marked_text(main_thread: &mut MayRunScript<'_>, document: NodeRef, text: &Utf16String) {
    let composition = &ensure_editing(&document).composition;
    if !is_fully_active(document) {
        // There is no page left to dispatch compositionend at.
        composition.take();
        return;
    }
    let Some(target) = active_input_events_target(main_thread, document, None) else {
        // Nothing editable to compose into. The document is still here, so end the session properly rather than
        // forgetting it.
        abandon(main_thread, document);
        return;
    };

    // https://w3c.github.io/uievents/#event-type-compositionstart
    // A user agent MUST dispatch this event when a text composition system is enabled and a new composition session is
    // about to begin (or has begun, depending on the text composition system) in preparation for composing a passage
    // of text.
    if !composition.is_in_progress.get() {
        // https://w3c.github.io/uievents/#event-type-compositionstart
        // CompositionEvent.data: the original string being edited, otherwise the empty string
        let original_string =
            get_selection(document).map_or_else(Utf16String::default, |it| selected_string(main_thread, it));
        composition.is_in_progress.set(true);
        if editing_follows_caret(document) {
            dismiss_suggestion(main_thread, document);
        }
        // https://w3c.github.io/uievents/#events-composition-canceling
        // If the initial compositionstart event is canceled then the text composition session SHOULD be terminated.
        // Regardless of whether or not the composition session is terminated, the compositionend event MUST be sent.
        // INTEROP: Other browsers honor the cancel the same way.
        let event_type = UserInputEventType::CompositionStart;
        if !dispatch_composition_event(main_thread, document, event_type, &original_string)
            || !target_is_still(main_thread, document, target)
        {
            abandon(main_thread, document);
            return;
        }
    }

    if let Some((start, end)) = composition.range(main_thread)
        && (text.as_units().is_empty()
            || cursor_position(main_thread, document).is_some_and(|caret| is_within(main_thread, caret, start, end)))
        && active_input_events_target(main_thread, document, Some(start.0)) == Some(target)
        && active_input_events_target(main_thread, document, Some(end.0)) == Some(target)
    {
        select(main_thread, target, start, end);
    }

    // https://w3c.github.io/input-events/#event-order-during-composition
    // During a composition session, whenever a text composition system updates its active text passage, a
    // compositionupdate event is dispatched. After each compositionupdate event, a pair of beforeinput and input events
    // are dispatched. The beforeinput and input events:
    //   Are not cancellable
    //   Have an inputType set to "insertCompositionText"
    //   Have a data attribute equal to that of the compositionupdate event
    //   Have a targetRange that surrounds the active text passage of the composition
    // The DOM contents of the active text passage are updated after the beforeinput event is dispatched and before the
    // input event is dispatched.
    //
    // NB: The UI Events spec (https://w3c.github.io/uievents/#events-composition-input-events) orders those the other
    //     way around: beforeinput, then compositionupdate, then the DOM update, then input.
    // https://github.com/w3c/uievents/issues/354
    // INTEROP: We match the ordering in other browsers and the Input Events spec, rather than the UI Events spec.
    //
    // https://w3c.github.io/uievents/#event-type-compositionupdate
    // A user agent SHOULD dispatch this event during a composition session when a text composition system updates its
    // active text passage with a new character, which is reflected in the string in CompositionEvent.data. In text
    // composition systems which keep the ongoing composition in sync with the input control, the compositionupdate
    // event MUST be dispatched before the control is updated.
    composition.last_marked_text.replace(text.clone());
    dispatch_composition_event(main_thread, document, UserInputEventType::CompositionUpdate, text);
    dispatch_beforeinput(main_thread, document, text);
    if !target_is_still(main_thread, document, target) {
        abandon(main_thread, document);
        return;
    }

    // The DOM update, which fires the matching input event (inputType insertCompositionText, isComposing true) from the
    // editing command for an editing host, or from the text control's value change for a form control.
    let previous = composition.marked.borrow().clone();
    target.insert_composition_text(main_thread, text);
    if target_is_still(main_thread, document, target) {
        composition.follow_reformatted_text(main_thread, document, previous.as_ref());
    }
}

fn select(main_thread: &mut MayRunScript<'_>, target: InputEventsTarget, start: BoundaryPoint, end: BoundaryPoint) {
    target.set_selection_anchor(main_thread, start.0, start.1, false);
    target.set_selection_focus(main_thread, end.0, end.1, false);
}

/// Fires the events that precede the insertion of a commit that replaces a range. Answers whether the insertion may
/// still proceed.
// INTEROP: Other browsers fire the same pair for such a commit.
fn dispatch_replacement_events(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    target: InputEventsTarget,
    text: &Utf16String,
) -> bool {
    // Only within a session; a compositionupdate outside one would've had no compositionstart to belong to. A
    // replacement can arrive without a session at all, as an input method corrects a word that was never composed.
    if is_composing(document) {
        ensure_editing(&document)
            .composition
            .last_marked_text
            .replace(text.clone());
        dispatch_composition_event(main_thread, document, UserInputEventType::CompositionUpdate, text);
        if !target_is_still(main_thread, document, target) {
            return false;
        }
    }

    dispatch_beforeinput(main_thread, document, text);
    target_is_still(main_thread, document, target)
}

/// Commits `text` over a range relative to the cursor in the surrounding text. Answers false for an invalid range.
fn commit_replacement(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    text: &Utf16String,
    replacement_start: i32,
    replacement_length: i32,
) -> bool {
    let Ok(replacement_length) = u32::try_from(replacement_length) else {
        return false;
    };
    let composition = &ensure_editing(&document).composition;
    if !is_fully_active(document) {
        composition.take();
        return true;
    }
    let Some(target) = active_input_events_target(main_thread, document, None) else {
        abandon(main_thread, document);
        return true;
    };
    let selection = InputMethodSelection::read(main_thread, document);
    let (node, cursor) = if selection.omitted != 0 {
        let node = selection.node.expect("only a text node can have omitted text");
        if active_input_events_target(main_thread, document, Some(node)) != Some(target) {
            return false;
        }
        (node, selection.surrounding_offset(selection.cursor))
    } else if let Some((node, offset)) = cursor_position(main_thread, document) {
        (node, offset as usize)
    } else {
        if composition.range(main_thread).is_some() {
            return false;
        }
        if dispatch_replacement_events(main_thread, document, target, text) {
            target.insert_composition_text(main_thread, text);
        }
        return true;
    };
    let Some(start) = cursor.checked_add_signed(replacement_start as isize) else {
        return false;
    };
    let Some(end) = start
        .checked_add(replacement_length as usize)
        .filter(|&end| end <= node.read(main_thread).length().saturating_sub(selection.omitted))
    else {
        return false;
    };
    let start = selection.dom_start(start) as u32;
    let end = if replacement_length == 0 {
        start
    } else {
        selection.dom_end(end) as u32
    };
    let previous = composition.marked.borrow().clone();
    select(main_thread, target, (node, start), (node, end));
    // INTEROP: A commit that replaces text around the caret is still composition-typed input in other browsers, so it
    //          carries inputType insertCompositionText, like every other insertion of an input method.
    let still_target = dispatch_replacement_events(main_thread, document, target, text);
    if still_target {
        target.insert_composition_text(main_thread, text);
    }

    // If the insertion failed, don't leave the correction selected for the next keystroke to replace.
    if selection.omitted != 0
        && !text.as_units().is_empty()
        && let Some(previous) = previous
        && composition
            .marked
            .borrow()
            .as_ref()
            .is_some_and(|range| Rc::ptr_eq(range, &previous))
        && let Some((_, end)) = composition.range(main_thread)
    {
        if still_target {
            select(main_thread, target, end, end);
        } else if target.kind == InputEventsTargetKind::TextControl {
            text_control::set_the_selection_range(
                main_thread,
                target.node,
                Some(end.1),
                Some(end.1),
                text_control::SELECTION_DIRECTION_NONE,
                text_control::SelectionSource::Dom,
            );
        }
    }
    true
}

/// Sets the marked text of `document`, the active document of its navigable. Runs script.
///
/// # Safety
///
/// `text` must be the raw word of a live string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_set_marked_text(document: EntryNode<'_>, text: usize) {
    let (mut main_thread, document) = document.enter_to_run_script();
    let main_thread = &mut main_thread;
    // SAFETY: Guaranteed by the caller.
    let text = unsafe { Utf16String::from_raw_borrowed(text) };
    // Platform input methods call this on each composition update, with the current marked/preedit text. LibWeb owns
    // the marked-text range, so each update replaces the previously-marked text. The UI doesn't track the preedit
    // extent or pass a replacement length. An empty marked string means there's no preedit: so, clear any text marked
    // thus far, and end the composition, rather than starting or keeping a composition that has no marked text.
    let is_empty = text.as_units().is_empty();
    let has_range = editing_of(&document).is_some_and(|editing| editing.composition.range(main_thread).is_some());
    if !is_empty || has_range {
        replace_marked_text(main_thread, document, &text);
    }
    if is_empty {
        // https://w3c.github.io/uievents/#event-type-compositionend
        // CompositionEvent.data: the string comprising the final result of the composition session, which MAY be
        // the empty string if the content has been deleted or if the composition process has been canceled
        end(main_thread, document, Some(&text));
    }
}

/// Commits `text` to `document`, the active document of its navigable, which ends the composition. `replacement_start`
/// and `replacement_length` are both zero where it replaces the marked text, if any. Runs script.
///
/// # Safety
///
/// `text` must be the raw word of a live string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_commit_composition(
    document: EntryNode<'_>,
    text: usize,
    replacement_start: i32,
    replacement_length: i32,
) {
    let (mut main_thread, document) = document.enter_to_run_script();
    let main_thread = &mut main_thread;
    // SAFETY: Guaranteed by the caller.
    let text = unsafe { Utf16String::from_raw_borrowed(text) };
    let committed_into = active_input_events_target(main_thread, document, None);
    let caret_before = cursor_position(main_thread, document);

    let replaces_a_range = replacement_start != 0 || replacement_length != 0;
    if !replaces_a_range || !commit_replacement(main_thread, document, &text, replacement_start, replacement_length) {
        // The input method has committed text and finished the composition. Replace the marked text with the committed
        // text, then end the composition, so the text becomes ordinary editable content.
        // INTEROP: Like in other browsers, committed text is inserted as one last composition update: inputType
        //          insertCompositionText, with isComposing true, and then, compositionend is dispatched. No separate
        //          insertText pair is fired for the commit.
        replace_marked_text(main_thread, document, &text);
    }
    end(main_thread, document, Some(&text));

    // Committed text that ends a word ends it as a typed character does, so the word gets the user's text replacement.
    let units = text.as_units();
    if units.is_empty() || !is_fully_active(document) {
        return;
    }
    // A commit the page canceled inserted nothing, and leaves the caret where it was.
    let caret_after = cursor_position(main_thread, document);
    if let Some(committed_into) = committed_into
        && caret_after.is_some()
        && caret_after != caret_before
    {
        committed_into.replace_word_after_typing(main_thread, units.code_unit_at(units.len() - 1).into());
    }
}

/// Ends the composition of `document`, if one goes on, which leaves the marked text in place. Runs script.
#[unsafe(no_mangle)]
pub extern "C" fn rust_editing_finish_composition(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter_to_run_script();
    end(&mut main_thread, document, None);
}

/// Drops the composition of `document` without dispatching anything, as its navigable gets another document.
#[unsafe(no_mangle)]
pub extern "C" fn rust_editing_forget_composition(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    if let Some(editing) = editing_of(&document) {
        editing.composition.take();
    }
}
