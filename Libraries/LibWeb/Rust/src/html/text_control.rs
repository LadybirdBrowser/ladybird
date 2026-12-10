/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state that input and textarea elements keep as text controls, and the APIs of their selection,
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-controls
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#textFieldSelection
//!
//! Both elements keep a TextControlCore, which C++ embeds in FormAssociatedTextControlElement, their second base after
//! HTMLElement, right after its table of virtual functions, followed by the text node of their shadow tree that shows
//! their value. It sits at the same offset in both, which lets the steps here reach it without asking which of the two
//! an element is. C++ keeps the user interface of the selection: its cursor movement, its rendering and its events,
//! which the steps here reach through hooks::text_control_step().

use core::cell::Cell;
use core::ptr::NonNull;

use crate::dom::character_data;
use crate::dom::element_objects::HTML_ELEMENT_PAYLOAD_OFFSET;
use crate::dom::hooks;
use crate::dom::hooks::TextControlStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::StringField;
use crate::dom::strings::units_equal;
use crate::dom::strings::units_slice;
use crate::editing::history;
use crate::html::input::InputException;
use crate::html::input_state;
use crate::html::input_state::INPUT_FACT_HAS_SELECTABLE_TEXT;
use crate::html::input_state::INPUT_FACT_SELECT_APPLIES;
use crate::html::input_state::INPUT_FACT_SELECTION_APPLIES;
use crate::html::input_state::INPUT_FACT_SELECTION_DIRECTION_APPLIES;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::equals_ignoring_case;
use crate::html::text_area;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The state of a text control that libweb_rust keeps, which C++ embeds in FormAssociatedTextControlElement.
#[repr(C)]
pub struct TextControlCore {
    /// The value of an input element, or the raw value of a textarea element.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-value
    /// https://html.spec.whatwg.org/multipage/form-elements.html#concept-textarea-raw-value
    pub value: StringField,
    /// The TEXT_CONTROL_*, INPUT_* and TEXT_AREA_* flags of the element.
    pub flags: Cell<u16>,
    /// The direction of the selection, a SELECTION_DIRECTION_*.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#selection-direction
    pub selection_direction: Cell<u8>,
    /// Which visual line the selection end renders on when it sits at a soft wrap boundary, a TEXT_AFFINITY_*.
    pub selection_end_affinity: Cell<u8>,
    /// The anchor and the focus of the selection, as code unit offsets into the relevant value. The focus of a backward
    /// selection is its start, so that the user extends it from there; without a selection, both are the text entry
    /// cursor position.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-selection
    pub selection_start: Cell<u32>,
    pub selection_end: Cell<u32>,
    /// The raw CSSPixels of the inline coordinate that consecutive moves of the selection end to other lines keep, until
    /// the selection changes another way, where TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE says there is one.
    pub line_move_inline_coordinate: Cell<i32>,
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-dirty
pub const TEXT_CONTROL_DIRTY_VALUE: u16 = 1 << 0;
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#user-validity
pub const TEXT_CONTROL_USER_VALIDITY: u16 = 1 << 1;
/// Whether a user edit, as opposed to a change made by a script, changed the value of the element last, which the
/// minlength and maxlength constraints apply to.
pub const TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT: u16 = 1 << 2;
/// https://html.spec.whatwg.org/multipage/input.html#concept-input-checked
pub const INPUT_CHECKED: u16 = 1 << 3;
/// https://html.spec.whatwg.org/multipage/input.html#concept-input-checked-dirty-flag
pub const INPUT_DIRTY_CHECKEDNESS: u16 = 1 << 4;
/// https://html.spec.whatwg.org/multipage/input.html#concept-input-indeterminate
pub const INPUT_INDETERMINATE: u16 = 1 << 5;
/// Whether the API value of a textarea element differs from its raw value, which it does where the raw value holds a
/// CR.
pub const TEXT_AREA_API_VALUE_DIFFERS: u16 = 1 << 6;
/// Whether the element keeps an inline coordinate for moves of the selection end to other lines.
pub const TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE: u16 = 1 << 7;
/// https://w3c.github.io/selection-api/#dfn-has-scheduled-selectionchange-event
#[expect(dead_code, reason = "C++ reads and writes the flag")]
pub const TEXT_CONTROL_HAS_SCHEDULED_SELECTIONCHANGE_EVENT: u16 = 1 << 8;
/// Whether edits that script makes with execCommand() reveal the cursor in the next rendering update instead of right
/// away, so that a run of them lays out the text control once instead of after each edit.
pub const TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE: u16 = 1 << 9;
/// Whether an edit left a reveal of the cursor for the next rendering update.
pub const TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL: u16 = 1 << 10;
/// The checkedness of an input element before its legacy-pre-activation behavior ran.
/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:legacy-pre-activation-behavior
pub const INPUT_CHECKED_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR: u16 = 1 << 11;
/// The indeterminateness of an input element before its legacy-pre-activation behavior ran.
pub const INPUT_INDETERMINATE_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR: u16 = 1 << 12;
/// Whether the user interacted with the element, as far as conditional mediation of Web Authentication goes, since it
/// got the focus.
pub const TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS: u16 = 1 << 13;
/// Whether an input element has changes to its value that it did not commit yet, as by firing a change event.
pub const INPUT_HAS_UNCOMMITTED_CHANGES: u16 = 1 << 14;
/// Whether a textarea element has a user edit that no change event has committed yet, whose value before the first
/// such edit its TextAreaCore keeps. It shares its bit with INPUT_HAS_UNCOMMITTED_CHANGES, which only input elements
/// have.
pub const TEXT_AREA_HAS_UNCOMMITTED_USER_EDIT: u16 = 1 << 14;
/// Whether the fragment parser is appending the attributes of an input element that it made.
pub const INPUT_PARSER_IS_APPENDING_ATTRIBUTES: u16 = 1 << 15;

// The directions of a selection, as C++'s HTML::SelectionDirection has them.
// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#selection-direction

pub const SELECTION_DIRECTION_FORWARD: u8 = 0;
pub const SELECTION_DIRECTION_BACKWARD: u8 = 1;
pub const SELECTION_DIRECTION_NONE: u8 = 2;

/// The affinity of a selection end that renders on the edge of the text that follows it, as C++'s TextAffinity has it.
pub const TEXT_AFFINITY_DOWNSTREAM: u8 = 0;

/// Where the TextControlCore of an input or textarea element starts: after its HTMLElement base, and the pointer to the
/// table of virtual functions of its FormAssociatedTextControlElement base.
pub const TEXT_CONTROL_CORE_OFFSET: usize = HTML_ELEMENT_PAYLOAD_OFFSET + size_of::<usize>();
/// Where the GC::Ptr to the text node that shows the value of an input or textarea element starts: right after its
/// TextControlCore.
pub const TEXT_CONTROL_TEXT_NODE_OFFSET: usize = TEXT_CONTROL_CORE_OFFSET + size_of::<TextControlCore>();

/// What made the selection of a text control change, as C++'s HTML::SelectionSource has it.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionSource {
    /// The user, as by moving the cursor.
    Ui,
    /// A script, through the APIs of the selection.
    Dom,
    /// A change of the value, as an edit or the value setter makes.
    ValueChange,
}

/// The fourth argument of setRangeText(), as Bindings::SelectionMode has it.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#selectionmode
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionMode {
    Select,
    Start,
    End,
    Preserve,
}

/// The core of `element`, an input or textarea element.
#[inline(always)]
pub(crate) fn text_control_core(element: &NodeRef) -> &TextControlCore {
    assert!(is_text_control(element));
    // SAFETY: HTMLInputElement and HTMLTextAreaElement hold a TextControlCore at TEXT_CONTROL_CORE_OFFSET, which
    //         HTML/HTMLInputElement.cpp and HTML/HTMLTextAreaElement.cpp assert, and it lives for as long as the
    //         element does.
    unsafe {
        NonNull::from(element.cell())
            .cast::<u8>()
            .add(TEXT_CONTROL_CORE_OFFSET)
            .cast::<TextControlCore>()
            .as_ref()
    }
}

#[inline(always)]
pub(crate) fn is_text_control(element: &NodeRef) -> bool {
    matches!(
        element.class_id(),
        NodeClassId::HTMLInputElement | NodeClassId::HTMLTextAreaElement
    )
}

/// The text node in the shadow tree of `text_control` that shows its value, where it has one.
#[inline(always)]
pub(crate) fn text_node(text_control: &NodeRef) -> Option<NodeRef> {
    assert!(is_text_control(text_control));
    // SAFETY: HTMLInputElement and HTMLTextAreaElement hold a GC::Ptr to a Text node at TEXT_CONTROL_TEXT_NODE_OFFSET,
    //         which HTML/HTMLInputElement.cpp and HTML/HTMLTextAreaElement.cpp assert, and visit it, which keeps the
    //         node it points at alive.
    unsafe {
        NonNull::from(text_control.cell())
            .cast::<u8>()
            .add(TEXT_CONTROL_TEXT_NODE_OFFSET)
            .cast::<Option<NonNull<NodeCell>>>()
            .read()
            .map(|cell| NodeRef::from_cell_unchecked(cell))
    }
}

impl TextControlCore {
    #[inline(always)]
    pub(crate) fn has(&self, flag: u16) -> bool {
        self.flags.get() & flag != 0
    }

    #[inline(always)]
    pub(crate) fn set(&self, flag: u16, value: bool) {
        let flags = self.flags.get();
        self.flags.set(if value { flags | flag } else { flags & !flag });
    }

    /// The value, as a reference of its own to it.
    #[inline(always)]
    pub(crate) fn value(&self) -> ak::Utf16String {
        self.value.to_utf16_string()
    }

    /// Sets the value to `value`, and answers the value it replaced.
    #[inline(always)]
    pub(crate) fn replace_value(&self, value: ak::Utf16String) -> ak::Utf16String {
        // SAFETY: C++ holds a live AK::Utf16String in the field, and nothing borrows its code units across a call that
        //         sets the value.
        unsafe { self.value.replace(value) }
    }

    /// The start of the selection, as the selectionStart IDL attribute has it where it applies.
    #[inline(always)]
    pub(crate) fn selection_start(&self) -> u32 {
        self.selection_start.get().min(self.selection_end.get())
    }

    /// The end of the selection, as the selectionEnd IDL attribute has it where it applies.
    #[inline(always)]
    pub(crate) fn selection_end(&self) -> u32 {
        self.selection_start.get().max(self.selection_end.get())
    }
}

/// Sets whether a user edit changed the value of `text_control` last to `value`, and restyles it where that changes,
/// as the minlength and maxlength constraints only apply to a value that a user edit changed last.
pub(crate) fn set_value_was_last_changed_by_user_edit(
    main_thread: &mut MainThread<'_>,
    text_control: NodeRef,
    value: bool,
) {
    let core = text_control_core(&text_control);
    if core.has(TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT) == value {
        return;
    }
    core.set(TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT, value);
    hooks::invalidate_style_after_validity_change(main_thread, text_control);
}

/// The relevant value of `text_control`.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
pub(crate) fn relevant_value(main_thread: &mut MainThread<'_>, text_control: NodeRef) -> ak::Utf16String {
    if text_control.class_id() == NodeClassId::HTMLTextAreaElement {
        return text_area::api_value(text_control);
    }

    // AD-HOC: If a text node is present, use that as the raw text buffer, so that it can differ from the sanitized or
    //         canonicalized value.
    if let Some(text_node) = text_node(&text_control) {
        return text_node.read(main_thread).data().to_utf16_string();
    }
    input_state::value(main_thread, text_control)
}

/// The length of the relevant value of `text_control`, which only a value that C++ works out needs a copy of.
fn relevant_value_length(main_thread: &mut MainThread<'_>, text_control: NodeRef) -> usize {
    if text_control.class_id() == NodeClassId::HTMLTextAreaElement {
        return text_area::api_value_length(text_control);
    }
    if let Some(text_node) = text_node(&text_control) {
        return text_node.read(main_thread).data().units().len();
    }
    if input_state::facts(input_state::type_state(text_control)) & input_state::INPUT_FACT_VALUE_MODE_VALUE != 0 {
        return text_control_core(&text_control).value.units().len();
    }
    input_state::value(main_thread, text_control).length_in_code_units()
}

/// Replaces `count` code units of the relevant value of `text_control` from `offset` on with `replacement`, as the
/// steps that edit it do.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
fn replace_range_of_relevant_value(
    main_thread: &mut MainThread<'_>,
    text_control: NodeRef,
    offset: usize,
    count: usize,
    replacement: &ak::Utf16StringUnits<'_>,
) {
    if text_control.class_id() == NodeClassId::HTMLTextAreaElement {
        // NB: Whoever sets the relevant value (setRangeText(), an edit) sets the selection afterward, so this doesn't
        //     move the cursor to the end, as the value setter does.
        text_area::replace_range_of_api_value(main_thread, text_control, offset, count, replacement);
        return;
    }
    let the_relevant_value = relevant_value(main_thread, text_control);
    let new_value = character_data::replaced_data(&the_relevant_value.as_units(), offset, count, replacement);
    drop(the_relevant_value);
    input_state::set_relevant_value(main_thread, text_control, new_value);
}

/// Sets the data of `text_node`, a Text node, to `data`, as its data setter does.
pub(crate) fn set_text_node_data(main_thread: &mut MainThread<'_>, text_node: NodeRef, data: &ak::Utf16String) {
    let length = text_node.read(main_thread).data().units().len();
    // SAFETY: The string lives for the call.
    let data_string = unsafe { crate::dom::strings::BorrowedString::from_raw(data.raw_identity()) };
    // NB: Since the offset is 0, it can never be above data's length, so this can never throw.
    let replaced = character_data::replace_data(main_thread, text_node, 0, length, data.as_units(), Some(data_string));
    debug_assert!(replaced);
}

/// Sets the user validity of `text_control`, an input or textarea element, to `value`, and restyles it where that
/// changes.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#user-validity
pub(crate) fn set_user_validity(main_thread: &mut MainThread<'_>, text_control: NodeRef, value: bool) {
    // `:user-valid` and `:user-invalid` turn on the first time the user has interacted with the control, which no
    // attribute and no value says. The style engine is told what the element now holds rather than asking.
    let core = text_control_core(&text_control);
    if core.has(TEXT_CONTROL_USER_VALIDITY) == value {
        return;
    }
    core.set(TEXT_CONTROL_USER_VALIDITY, value);
    hooks::invalidate_style_after_validity_change(main_thread, text_control);
}

/// What changing the relevant value of `text_control` does to its selection and its directionality.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
pub(crate) fn relevant_value_was_changed(main_thread: &mut MainThread<'_>, text_control: NodeRef) {
    let has_auto_dir = text_control
        .read(main_thread)
        .as_element()
        .and_then(|element| attribute_in_no_namespace(element, "dir"))
        .is_some_and(|dir| equals_ignoring_case(dir.units(), "auto"));
    if has_auto_dir {
        hooks::text_control_step(
            main_thread,
            text_control,
            TextControlStep::InvalidateStyleAfterDirectionalityChange,
            false,
            SelectionSource::ValueChange,
        );
    }

    let core = text_control_core(&text_control);
    core.set(TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE, false);
    let relevant_value_length = relevant_value_length(main_thread, text_control);
    // NB: The length truncates to the width of the offsets, as it did in C++.
    #[expect(clippy::cast_possible_truncation, reason = "the offsets are 32 bits wide")]
    let clamped_length = relevant_value_length as u32;
    let start = core.selection_start.get();
    let end = core.selection_end.get();

    // 1. If the element has a selection:
    // NB: A selection the user extended backward has its start past its end.
    if start != end {
        // 1. If the start of the selection is now past the end of the relevant value, set it to the end of the relevant
        //    value.
        if start as usize > relevant_value_length {
            core.selection_start.set(clamped_length);
        }

        // 2. If the end of the selection is now past the end of the relevant value, set it to the end of the relevant
        //    value.
        if end as usize > relevant_value_length {
            core.selection_end.set(clamped_length);
        }

        // 3. If the user agent does not support empty selection, and both the start and end of the selection are now
        //    pointing to the end of the relevant value, then instead set the element's text entry cursor position to
        //    the end of the relevant value, removing any selection.
        // NOTE: We support empty selections.
        return;
    }

    // 2. Otherwise, the element must have a text entry cursor position position. If it is now past the end of the
    //    relevant value, set it to the end of the relevant value.
    // NB: With no selection, the start and the end of the selection both hold the text entry cursor position.
    if start as usize > relevant_value_length {
        core.selection_start.set(clamped_length);
        core.selection_end.set(clamped_length);
    }
}

/// Reveals the cursor of `text_control` that an earlier execCommand() edit left for the next rendering update, unless
/// execCommand() is making edits right now.
fn reveal_cursor_if_pending_and_immediate(main_thread: &mut MainThread<'_>, text_control: NodeRef) {
    let core = text_control_core(&text_control);
    if core.has(TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE)
        || !core.has(TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL)
    {
        return;
    }
    hooks::text_control_step(
        main_thread,
        text_control,
        TextControlStep::ScrollCursorIntoView,
        false,
        SelectionSource::Dom,
    );
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#set-the-selection-range
pub(crate) fn set_the_selection_range(
    main_thread: &mut MainThread<'_>,
    text_control: NodeRef,
    start: Option<u32>,
    end: Option<u32>,
    direction: u8,
    source: SelectionSource,
) {
    // NB: A cursor reveal that an earlier execCommand() edit left pending is for the cursor that edit placed, so reveal
    //     it before the selection moves. Edits that execCommand() is making right now set the selection here too, and
    //     they keep their reveal pending.
    reveal_cursor_if_pending_and_immediate(main_thread, text_control);

    // 1. If start is null, let start be 0.
    let start = start.unwrap_or(0);

    // 2. If end is null, let end be 0.
    let end = end.unwrap_or(0);

    // 3. Set the selection of the text control to the sequence of code units within the relevant value starting with
    //    the code unit at the startth position (in logical order) and ending with the code unit at the (end-1)th
    //    position. Arguments greater than the length of the relevant value of the text control (including the special
    //    value infinity) must be treated as pointing at the end of the text control.
    // NB: The length truncates to the width of the offsets, as it did in C++.
    #[expect(clippy::cast_possible_truncation, reason = "the offsets are 32 bits wide")]
    let relevant_value_length = relevant_value_length(main_thread, text_control) as u32;
    let mut new_selection_start = start.min(relevant_value_length);
    let mut new_selection_end = end.min(relevant_value_length);

    //    If end is less than or equal to start, then the start of the selection and the end of the selection must both
    //    be placed immediately before the character with offset end. In UAs where there is no concept of an empty
    //    selection, this must set the cursor to be just before the character with offset end.
    new_selection_start = new_selection_start.min(new_selection_end);

    // NB: The core holds the anchor and the focus of the selection. The focus of a backward selection is its start, so
    //     that the user extends it from there.
    if direction == SELECTION_DIRECTION_BACKWARD {
        core::mem::swap(&mut new_selection_start, &mut new_selection_end);
    }

    let core = text_control_core(&text_control);
    let mut was_modified =
        core.selection_start.get() != new_selection_start || core.selection_end.get() != new_selection_end;
    core.selection_start.set(new_selection_start);
    core.selection_end.set(new_selection_end);
    core.selection_end_affinity.set(TEXT_AFFINITY_DOWNSTREAM);
    core.set(TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE, false);

    // 4. If direction is not identical to either "backward" or "forward", or if the direction argument was not given,
    //    set direction to "none".
    // NOTE: This is handled by the callers, see selection_direction_from_string().

    // 5. Set the selection direction of the text control to direction.
    was_modified |= core.selection_direction.get() != direction;
    core.selection_direction.set(direction);

    // 6. If the previous steps caused the selection of the text control to be modified (in either extent or
    //    direction), then queue an element task on the user interaction task source given the element to fire an event
    //    named select at the element, with the bubbles attribute initialized to true.
    if was_modified {
        // AD-HOC: We don't fire the event if the user moves the cursor without selecting any text, or if the cursor
        //         moves because the value changed (an edit, or the value setter). This is not in the spec but matches
        //         how other browsers behave.
        let fire_select_event = source == SelectionSource::Dom
            || (source == SelectionSource::Ui && core.selection_start.get() != core.selection_end.get());
        hooks::text_control_step(
            main_thread,
            text_control,
            TextControlStep::SelectionWasChanged,
            fire_select_event,
            source,
        );
    }
}

/// The selection direction that `value` names: "forward", "backward", or "none" for anything else.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#set-the-selection-direction
pub(crate) fn selection_direction_from_string(value: Option<&ak::Utf16String>) -> u8 {
    // To set the selection direction of an element to a given direction, update the element's selection direction to
    // the given direction, unless the direction is "none" and the platform does not support that direction; in that
    // case, update the element's selection direction to "forward".
    let Some(value) = value else {
        return SELECTION_DIRECTION_NONE;
    };
    let units = value.as_units();
    if crate::dom::strings::units_equal_ascii(units, "forward") {
        SELECTION_DIRECTION_FORWARD
    } else if crate::dom::strings::units_equal_ascii(units, "backward") {
        SELECTION_DIRECTION_BACKWARD
    } else {
        SELECTION_DIRECTION_NONE
    }
}

/// Whether `text_control` is an input element that the facts in `fact` do not apply to.
#[inline(always)]
fn is_input_without(text_control: NodeRef, fact: u32) -> bool {
    text_control.class_id() == NodeClassId::HTMLInputElement
        && input_state::facts(input_state::type_state(text_control)) & fact == 0
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-select
pub(crate) fn select(main_thread: &mut MainThread<'_>, text_control: NodeRef) {
    // 1. If this element is an input element, and either select() does not apply to this element or the corresponding
    //    control has no selectable text, return.
    let select_does_not_apply = |text_control| {
        is_input_without(text_control, INPUT_FACT_SELECT_APPLIES)
            || is_input_without(text_control, INPUT_FACT_HAS_SELECTABLE_TEXT)
    };
    if select_does_not_apply(text_control) {
        return;
    }

    // INTEROP: select() also focuses the control, without scrolling it into view. Sites rely on this to focus an
    //          input, e.g. Instagram's search box.
    hooks::text_control_step(
        main_thread,
        text_control,
        TextControlStep::FocusWithoutScrolling,
        false,
        SelectionSource::Dom,
    );

    // AD-HOC: Focus event handlers may have changed the control's type, so check step 1 again.
    if select_does_not_apply(text_control) {
        return;
    }

    // 2. Set the selection range with 0 and infinity.
    set_the_selection_range(
        main_thread,
        text_control,
        Some(0),
        Some(u32::MAX),
        SELECTION_DIRECTION_NONE,
        SelectionSource::Dom,
    );
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionstart
pub(crate) fn selection_start_binding(text_control: NodeRef) -> Option<u32> {
    // 1. If this element is an input element, and selectionStart does not apply to this element, return null.
    if is_input_without(text_control, INPUT_FACT_SELECTION_APPLIES) {
        return None;
    }

    // 2. If there is no selection, return the code unit offset within the relevant value to the character that
    //    immediately follows the text entry cursor.
    // 3. Return the code unit offset within the relevant value to the character that immediately follows the start of
    //    the selection.
    Some(text_control_core(&text_control).selection_start())
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#textFieldSelection:dom-textarea/input-selectionstart-2
pub(crate) fn set_selection_start_binding(
    main_thread: &mut MainThread<'_>,
    text_control: NodeRef,
    value: Option<u32>,
) -> Result<(), InputException> {
    // 1. If this element is an input element, and selectionStart does not apply to this element, throw an
    //    "InvalidStateError" DOMException.
    if is_input_without(text_control, INPUT_FACT_SELECTION_APPLIES) {
        return Err(InputException::InvalidState(
            "setSelectionStart does not apply to this input type",
        ));
    }

    // 2. Let end be the value of this element's selectionEnd attribute.
    let core = text_control_core(&text_control);
    let mut end = core.selection_end();

    // 3. If end is less than the given value, set end to the given value.
    if let Some(value) = value
        && end < value
    {
        end = value;
    }

    // 4. Set the selection range with the given value, end, and the value of this element's selectionDirection
    //    attribute.
    let direction = core.selection_direction.get();
    set_the_selection_range(
        main_thread,
        text_control,
        value,
        Some(end),
        direction,
        SelectionSource::Dom,
    );
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionend
pub(crate) fn selection_end_binding(text_control: NodeRef) -> Option<u32> {
    // 1. If this element is an input element, and selectionEnd does not apply to this element, return null.
    if is_input_without(text_control, INPUT_FACT_SELECTION_APPLIES) {
        return None;
    }

    // 2. If there is no selection, return the code unit offset within the relevant value to the character that
    //    immediately follows the text entry cursor.
    // 3. Return the code unit offset within the relevant value to the character that immediately follows the end of
    //    the selection.
    Some(text_control_core(&text_control).selection_end())
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#textFieldSelection:dom-textarea/input-selectionend-3
pub(crate) fn set_selection_end_binding(
    main_thread: &mut MainThread<'_>,
    text_control: NodeRef,
    value: Option<u32>,
) -> Result<(), InputException> {
    // 1. If this element is an input element, and selectionEnd does not apply to this element, throw an
    //    "InvalidStateError" DOMException.
    if is_input_without(text_control, INPUT_FACT_SELECTION_APPLIES) {
        return Err(InputException::InvalidState(
            "setSelectionEnd does not apply to this input type",
        ));
    }

    // 2. Set the selection range with the value of this element's selectionStart attribute, the given value, and the
    //    value of this element's selectionDirection attribute.
    let core = text_control_core(&text_control);
    let (start, direction) = (core.selection_start(), core.selection_direction.get());
    set_the_selection_range(
        main_thread,
        text_control,
        Some(start),
        value,
        direction,
        SelectionSource::Dom,
    );
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectiondirection
pub(crate) fn selection_direction_binding(text_control: NodeRef) -> Option<&'static str> {
    // 1. If this element is an input element, and selectionDirection does not apply to this element, return null.
    // NB: As in C++, this asks whether selectionStart applies.
    if is_input_without(text_control, INPUT_FACT_SELECTION_APPLIES) {
        return None;
    }

    // 2. Return this element's selection direction.
    Some(match text_control_core(&text_control).selection_direction.get() {
        SELECTION_DIRECTION_FORWARD => "forward",
        SELECTION_DIRECTION_BACKWARD => "backward",
        _ => "none",
    })
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectiondirection
pub(crate) fn set_selection_direction_binding(
    main_thread: &mut MainThread<'_>,
    text_control: NodeRef,
    direction: Option<&ak::Utf16String>,
) -> Result<(), InputException> {
    // 1. If this element is an input element, and selectionDirection does not apply to this element, throw an
    //    "InvalidStateError" DOMException.
    if is_input_without(text_control, INPUT_FACT_SELECTION_DIRECTION_APPLIES) {
        return Err(InputException::InvalidState(
            "selectionDirection does not apply to element",
        ));
    }

    // 2. Set the selection range with the value of this element's selectionStart attribute, the value of this
    //    element's selectionEnd attribute, and the given value.
    let core = text_control_core(&text_control);
    let (start, end) = (core.selection_start(), core.selection_end());
    let direction = selection_direction_from_string(direction);
    set_the_selection_range(
        main_thread,
        text_control,
        Some(start),
        Some(end),
        direction,
        SelectionSource::Dom,
    );
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setselectionrange
pub(crate) fn set_selection_range(
    main_thread: &mut MainThread<'_>,
    text_control: NodeRef,
    start: Option<u32>,
    end: Option<u32>,
    direction: Option<&ak::Utf16String>,
) -> Result<(), InputException> {
    // 1. If this element is an input element, and setSelectionRange() does not apply to this element, throw an
    //    "InvalidStateError" DOMException.
    if is_input_without(text_control, INPUT_FACT_SELECTION_APPLIES) {
        return Err(InputException::InvalidState(
            "setSelectionRange does not apply to this input type",
        ));
    }

    // 2. Set the selection range with start, end, and direction.
    let direction = selection_direction_from_string(direction);
    set_the_selection_range(main_thread, text_control, start, end, direction, SelectionSource::Dom);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setrangetext
/// `range` holds the second, third and fourth arguments, where the method has more than one.
pub(crate) fn set_range_text_binding(
    main_thread: &mut MainThread<'_>,
    text_control: NodeRef,
    replacement: &ak::Utf16String,
    range: Option<(u32, u32, SelectionMode)>,
) -> Result<(), InputException> {
    // 1. If this element is an input element, and setRangeText() does not apply to this element, throw an
    //    "InvalidStateError" DOMException.
    if is_input_without(text_control, INPUT_FACT_SELECTION_APPLIES) {
        return Err(InputException::InvalidState(
            "setRangeText does not apply to this input type",
        ));
    }

    // 3. If the method has only one argument, then let start and end have the values of the selectionStart attribute
    //    and the selectionEnd attribute respectively.
    let (start, end, selection_mode) = range.unwrap_or_else(|| {
        let core = text_control_core(&text_control);
        (core.selection_start(), core.selection_end(), SelectionMode::Preserve)
    });
    set_range_text(
        main_thread,
        text_control,
        replacement,
        start,
        end,
        selection_mode,
        SelectionSource::Dom,
    )
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setrangetext
/// From step 2 on.
pub(crate) fn set_range_text(
    main_thread: &mut MainThread<'_>,
    text_control: NodeRef,
    replacement: &ak::Utf16String,
    mut start: u32,
    mut end: u32,
    selection_mode: SelectionMode,
    selection_source: SelectionSource,
) -> Result<(), InputException> {
    // 2. Set this element's dirty value flag to true.
    let core = text_control_core(&text_control);
    core.set(TEXT_CONTROL_DIRTY_VALUE, true);

    // 3. If the method has only one argument, then let start and end have the values of the selectionStart attribute
    //    and the selectionEnd attribute respectively. Otherwise, let start, end have the values of the second and third
    //    arguments respectively.
    // NOTE: This is handled by the caller.

    // 4. If start is greater than end, then throw an "IndexSizeError" DOMException.
    if start > end {
        return Err(InputException::IndexSize(
            "The start argument must be less than or equal to the end argument",
        ));
    }

    // 5. If start is greater than the length of the relevant value of the text control, then set it to the length of
    //    the relevant value of the text control.
    let the_relevant_value = relevant_value(main_thread, text_control);
    let relevant_value_units = the_relevant_value.as_units();
    let relevant_value_length = the_relevant_value.length_in_code_units();
    // NB: The length truncates to the width of the offsets, as it did in C++.
    #[expect(clippy::cast_possible_truncation, reason = "the offsets are 32 bits wide")]
    if start as usize > relevant_value_length {
        start = relevant_value_length as u32;
    }

    // 6. If end is greater than the length of the relevant value of the text control, then set it to the length of
    //    the relevant value of the text control.
    #[expect(clippy::cast_possible_truncation, reason = "the offsets are 32 bits wide")]
    if end as usize > relevant_value_length {
        end = relevant_value_length as u32;
    }

    // NB: Edits, undo, and redo replace text through here too, so only a call from script is a script's change. And a
    //     replacement that leaves the value as it was doesn't change who changed it last.
    let replacement_units = replacement.as_units();
    let (start_index, end_index) = (start as usize, end as usize);
    if !units_equal(
        units_slice(relevant_value_units, start_index, end_index),
        replacement_units,
    ) {
        set_value_was_last_changed_by_user_edit(main_thread, text_control, selection_source != SelectionSource::Dom);
    }

    // 7. Let selection start be the current value of the selectionStart attribute.
    let mut selection_start = core.selection_start();

    // 8. Let selection end be the current value of the selectionEnd attribute.
    let mut selection_end = core.selection_end();

    // 9. If start is less than end, delete the sequence of code units within the element's relevant value starting
    //    with the code unit at the startth position and ending with the code unit at the (end-1)th position.
    // 10. Insert the value of the first argument into the text of the relevant value of the text control, immediately
    //     before the startth code unit.
    // NB: Done below, once a pending cursor reveal is done.
    let new_length = replacement.length_in_code_units();
    drop(the_relevant_value);

    // NB: A cursor reveal that an earlier execCommand() edit left pending is for the cursor that edit placed, so reveal
    //     it while that cursor is still within the value, as setting the selection range does.
    reveal_cursor_if_pending_and_immediate(main_thread, text_control);

    // NB: Setting the relevant value clamps the selection to the new length, and the selection the last step sets
    //     would then seem unchanged, firing no select or selectionchange event. That step starts from the selection as
    //     it was, so keep it.
    let selection_start_before = core.selection_start.get();
    let selection_end_before = core.selection_end.get();
    let selection_direction_before = core.selection_direction.get();
    replace_range_of_relevant_value(
        main_thread,
        text_control,
        start_index,
        end_index - start_index,
        &replacement_units,
    );
    let core = text_control_core(&text_control);
    core.selection_start.set(selection_start_before);
    core.selection_end.set(selection_end_before);
    core.selection_direction.set(selection_direction_before);

    // 11. Let new length be the length of the value of the first argument.
    // 12. Let new end be the sum of start and new length.
    // NB: The sum truncates to the width of the offsets, as it did in C++.
    #[expect(clippy::cast_possible_truncation, reason = "the offsets are 32 bits wide")]
    let new_end = (start as usize).wrapping_add(new_length) as u32;

    // 13. Run the appropriate set of substeps from the following list:
    match selection_mode {
        // If the fourth argument's value is "select"
        SelectionMode::Select => {
            // Let selection start be start.
            selection_start = start;

            // Let selection end be new end.
            selection_end = new_end;
        }

        // If the fourth argument's value is "start"
        SelectionMode::Start => {
            // Let selection start and selection end be start.
            selection_start = start;
            selection_end = start;
        }

        // If the fourth argument's value is "end"
        SelectionMode::End => {
            // Let selection start and selection end be new end.
            selection_start = new_end;
            selection_end = new_end;
        }

        // If the fourth argument's value is "preserve"
        SelectionMode::Preserve => {
            // 1. Let old length be end minus start.
            let old_length = end - start;

            // 2. Let delta be new length minus old length.
            // NB: The difference wraps around, as it did in C++.
            #[expect(clippy::cast_possible_truncation, reason = "the offsets are 32 bits wide")]
            let delta = new_length.wrapping_sub(old_length as usize) as u32;

            // 3. If selection start is greater than end, then increment it by delta. (If delta is negative, i.e. the
            //    new text is shorter than the old text, then this will decrease the value of selection start.)
            //    Otherwise: if selection start is greater than start, then set it to start. (This snaps the start of
            //    the selection to the start of the new text if it was in the middle of the text that it replaced.)
            if selection_start > end {
                selection_start = selection_start.wrapping_add(delta);
            } else if selection_start > start {
                selection_start = start;
            }

            // 4. If selection end is greater than end, then increment it by delta in the same way. Otherwise: if
            //    selection end is greater than start, then set it to new end. (This snaps the end of the selection to
            //    the end of the new text if it was in the middle of the text that it replaced.)
            if selection_end > end {
                selection_end = selection_end.wrapping_add(delta);
            } else if selection_end > start {
                selection_end = new_end;
            }
        }
    }

    // 14. Set the selection range with selection start and selection end.
    set_the_selection_range(
        main_thread,
        text_control,
        Some(selection_start),
        Some(selection_end),
        SELECTION_DIRECTION_NONE,
        selection_source,
    );

    // NB: A script's replacement ends typing coalescence in the editing history even when the selection ends up where
    //     it was, so the next typed text doesn't join the undo step of the text typed before it.
    if selection_source == SelectionSource::Dom {
        history::selection_changed(main_thread, text_control.document());
    }

    Ok(())
}

/// The selected text of `text_control`, as the stringifier of the selection has it where the element is active, or
/// none where it has no selected text to show.
/// https://w3c.github.io/selection-api/#dom-selection-stringifier
pub(crate) fn selected_text_for_stringifier(
    main_thread: &mut MainThread<'_>,
    text_control: NodeRef,
) -> Option<ak::Utf16String> {
    let is_input = text_control.class_id() == NodeClassId::HTMLInputElement;
    if is_input && is_input_without(text_control, INPUT_FACT_HAS_SELECTABLE_TEXT) {
        return None;
    }

    let core = text_control_core(&text_control);
    let start = core.selection_start() as usize;
    let end = core.selection_end() as usize;
    if start >= end {
        return None;
    }

    if is_input {
        match input_state::type_state(text_control) {
            crate::dom::element_core::INPUT_TYPE_STATE_TEXT
            | crate::dom::element_core::INPUT_TYPE_STATE_SEARCH
            | crate::dom::element_core::INPUT_TYPE_STATE_TELEPHONE
            | crate::dom::element_core::INPUT_TYPE_STATE_URL
            | crate::dom::element_core::INPUT_TYPE_STATE_EMAIL => {}
            crate::dom::element_core::INPUT_TYPE_STATE_PASSWORD => {
                // 0x2022 is BULLET character
                return Some(ak::Utf16String::from_utf16(&vec![0x2022; end - start]));
            }
            _ => return None,
        }
    }

    let value = relevant_value(main_thread, text_control);
    Some(match value.as_units() {
        ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => {
            ak::Utf16String::from_latin1(&units[start..end])
        }
        ak::Utf16StringUnits::Utf16(units) => ak::Utf16String::from_utf16(&units[start..end]),
    })
}

/// Answers the text control of `element`, whose raw word C++ passes, as a NodeRef, with the main thread.
///
/// # Safety
///
/// The element must be a live input or textarea element, and the call must be made on the main thread.
unsafe fn text_control_entry(element: &NodeCell) -> (MainThread<'static>, NodeRef) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    (main_thread, element)
}

/// The relevant value of `text_control`, an input or textarea element, which passes to the caller as a raw reference,
/// for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_text_control_relevant_value(text_control: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, text_control) = unsafe { text_control_entry(text_control) };
    relevant_value(&mut main_thread, text_control).into_raw()
}

/// Runs what changing the relevant value of `text_control`, an input or textarea element, does, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_text_control_relevant_value_was_changed(text_control: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, text_control) = unsafe { text_control_entry(text_control) };
    relevant_value_was_changed(&mut main_thread, text_control);
}

/// Sets the selection range of `text_control`, an input or textarea element, where `has_start` and `has_end` say
/// whether `start` and `end` are given, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_text_control_set_the_selection_range(
    text_control: &NodeCell,
    has_start: bool,
    start: u32,
    has_end: bool,
    end: u32,
    direction: u8,
    source: SelectionSource,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, text_control) = unsafe { text_control_entry(text_control) };
    set_the_selection_range(
        &mut main_thread,
        text_control,
        has_start.then_some(start),
        has_end.then_some(end),
        direction,
        source,
    );
}

/// Runs setRangeText() for `text_control`, an input or textarea element, from its step 2, with the string whose raw
/// reference `replacement` passes in, for C++. Answers false where that throws an "IndexSizeError" DOMException.
///
/// # Safety
///
/// The element must be live, `replacement` a raw reference to a string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_text_control_set_range_text(
    text_control: &NodeCell,
    replacement: usize,
    start: u32,
    end: u32,
    selection_mode: SelectionMode,
    selection_source: SelectionSource,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, text_control) = unsafe { text_control_entry(text_control) };
    // SAFETY: The caller passes one reference to the string.
    let replacement = unsafe { ak::Utf16String::from_raw_owned(replacement) };
    set_range_text(
        &mut main_thread,
        text_control,
        &replacement,
        start,
        end,
        selection_mode,
        selection_source,
    )
    .is_ok()
}

/// The selected text of `text_control`, an input or textarea element, for the stringifier of the selection, which
/// passes to the caller as a raw reference, or 0 where it has none, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_text_control_selected_text_for_stringifier(text_control: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, text_control) = unsafe { text_control_entry(text_control) };
    selected_text_for_stringifier(&mut main_thread, text_control).map_or(0, ak::Utf16String::into_raw)
}
