/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state that input and textarea elements keep as text controls, and the APIs of their selection,
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-controls
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#textFieldSelection
//!
//! Both elements keep a TextControlCore right after the prefix of their HTMLElement.

use crate::css::state_invalidation::invalidate_after_validity_change;
use crate::dom::entry_node::EntryNode;
use crate::dom::scroll_hooks;
use core::cell::Cell;
use core::ptr::NonNull;

use libgc_api::Trace;

use crate::css::style::language_inputs;
use crate::dom::character_data;
use crate::dom::dispatch::retarget_node;
use crate::dom::dispatch::{EVENT_INIT_BUBBLES, SELECT, fire_an_event};
use crate::dom::element_objects::HTML_ELEMENT_PAYLOAD_OFFSET;
use crate::dom::hooks;
use crate::dom::hooks::TextControlStep;
use crate::dom::layout_invalidation::set_needs_repaint;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DOCUMENT_STYLE_EDITING_FOLLOWS_CARET;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::selectionchange_event_dispatching::schedule_a_selectionchange_event;
use crate::dom::strings::StringField;
use crate::dom::strings::units_equal;
use crate::dom::strings::units_slice;
use crate::dom::text_cursor::scroll_text_offset_into_view;
use crate::editing::document_editing;
use crate::editing::history;
use crate::html::data_list_suggestions::{accepts_multiple_email_addresses, show_data_list_suggestions};
use crate::html::event_loop::task::{TaskSource, queue_an_element_task};
use crate::html::focus::{RequestedFocusVisibility, ScrollIntoViewOnFocus, focus, focused_area};
use crate::html::html_text_area_element;
use crate::html::input::InputException;
use crate::html::input_state;
use crate::html::input_state::INPUT_FACT_HAS_SELECTABLE_TEXT;
use crate::html::input_state::INPUT_FACT_SELECT_APPLIES;
use crate::html::input_state::INPUT_FACT_SELECTION_APPLIES;
use crate::html::input_state::INPUT_FACT_SELECTION_DIRECTION_APPLIES;
use crate::page;
use crate::stage::MainThread;

#[derive(Trace)]
#[repr(C)]
pub struct TextControlCore {
    /// The value of an input element, or the raw value of a textarea element.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-value
    /// https://html.spec.whatwg.org/multipage/form-elements.html#concept-textarea-raw-value
    #[gc(untraced = "a string holds no cells")]
    pub value: StringField,
    /// The TEXT_CONTROL_*, INPUT_* and TEXT_AREA_* flags of the element.
    #[gc(untraced = "flags hold no cells")]
    pub flags: Cell<u16>,
    /// The direction of the selection, a SELECTION_DIRECTION_*.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#selection-direction
    #[gc(untraced = "a direction holds no cells")]
    pub selection_direction: Cell<u8>,
    /// Which visual line the selection end renders on when it sits at a soft wrap boundary, a TEXT_AFFINITY_*.
    #[gc(untraced = "an affinity holds no cells")]
    pub selection_end_affinity: Cell<u8>,
    /// The anchor and the focus of the selection, as code unit offsets into the relevant value. The focus of a backward
    /// selection is its start, so that the user extends it from there; without a selection, both are the text entry
    /// cursor position.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-selection
    #[gc(untraced = "an offset holds no cells")]
    pub selection_start: Cell<u32>,
    #[gc(untraced = "an offset holds no cells")]
    pub selection_end: Cell<u32>,
    /// The raw CSSPixels of the inline coordinate that consecutive moves of the selection end to other lines keep, until
    /// the selection changes another way, where TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE says there is one.
    #[gc(untraced = "a coordinate holds no cells")]
    pub line_move_inline_coordinate: Cell<i32>,
    pub text_node: NodeMember,
    /// https://w3c.github.io/selection-api/#dfn-has-scheduled-selectionchange-event
    #[gc(untraced = "a flag holds no cells")]
    pub(crate) has_scheduled_selectionchange_event: Cell<bool>,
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
/// Whether the picker of an input element that supports one is open. Only an input element has it, so it shares its bit
/// with TEXT_AREA_API_VALUE_DIFFERS.
pub const INPUT_PICKER_IS_OPEN: u16 = 1 << 6;
/// Whether the element keeps an inline coordinate for moves of the selection end to other lines.
pub const TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE: u16 = 1 << 7;
/// Whether edits that script makes with execCommand() reveal the cursor in the next rendering update instead of right
/// away, so that a run of them lays out the text control once instead of after each edit.
pub const TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE: u16 = 1 << 8;
/// Whether an edit left a reveal of the cursor for the next rendering update.
pub const TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL: u16 = 1 << 9;
/// The checkedness of an input element before its legacy-pre-activation behavior ran.
/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:legacy-pre-activation-behavior
pub const INPUT_CHECKED_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR: u16 = 1 << 10;
/// The indeterminateness of an input element before its legacy-pre-activation behavior ran.
pub const INPUT_INDETERMINATE_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR: u16 = 1 << 11;
/// Whether the user interacted with the element, as far as conditional mediation of Web Authentication goes, since it
/// got the focus.
pub const TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS: u16 = 1 << 12;
/// Whether an input element has changes to its value that it did not commit yet, as by firing a change event.
pub const INPUT_HAS_UNCOMMITTED_CHANGES: u16 = 1 << 13;
/// Whether a textarea element has a user edit that no change event has committed yet, whose value before the first
/// such edit its TextAreaCore keeps. It shares its bit with INPUT_HAS_UNCOMMITTED_CHANGES, which only input elements
/// have.
pub const TEXT_AREA_HAS_UNCOMMITTED_USER_EDIT: u16 = 1 << 13;
/// Whether the fragment parser is appending the attributes of an input element that it made.
pub const INPUT_PARSER_IS_APPENDING_ATTRIBUTES: u16 = 1 << 14;

// The directions of a selection.
// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#selection-direction

pub const SELECTION_DIRECTION_FORWARD: u8 = 0;
pub const SELECTION_DIRECTION_BACKWARD: u8 = 1;
pub const SELECTION_DIRECTION_NONE: u8 = 2;

/// The affinity of a selection end that renders on the edge of the text that follows it.
pub const TEXT_AFFINITY_DOWNSTREAM: u8 = 0;

pub(crate) const TEXT_CONTROL_CORE_OFFSET: usize = HTML_ELEMENT_PAYLOAD_OFFSET;

/// What made the selection of a text control change.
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
    // SAFETY: An input or textarea element holds a TextControlCore at TEXT_CONTROL_CORE_OFFSET, which
    //         html/html_input_element.rs and html/html_text_area_element.rs assert, and it lives for as long as the
    //         element does.
    unsafe {
        NonNull::from(element.cell())
            .cast::<u8>()
            .add(TEXT_CONTROL_CORE_OFFSET)
            .cast::<TextControlCore>()
            .as_ref()
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_text_control_core(element: EntryNode<'_>) -> NonNull<TextControlCore> {
    let (_, element) = element.enter();
    NonNull::from(text_control_core(&element))
}

#[inline(always)]
pub(crate) fn is_text_control(element: &NodeRef) -> bool {
    element.class_id().is_a(NodeClassId::FormAssociatedTextControlElement)
}

/// Whether `text_control`, an input or textarea element, has a selection, which only some types of input elements do.
pub(crate) fn has_selection(text_control: NodeRef) -> bool {
    !is_input_without(text_control, INPUT_FACT_SELECTION_APPLIES)
}

/// The text node in the shadow tree of `text_control` that shows its value, where it has one.
#[inline(always)]
pub(crate) fn text_node(text_control: &NodeRef) -> Option<NodeRef> {
    // SAFETY: The element visits its text node, which keeps it alive.
    unsafe { NodeRef::from_member(&text_control_core(text_control).text_node) }
}

/// Points the text node of `text_control`, an input or textarea element, at `text_node`.
pub(crate) fn set_text_node(text_control: NodeRef, text_node: Option<NodeRef>) {
    text_control_core(&text_control)
        .text_node
        .set(text_node.map(NodeRef::pointer));
}

impl TextControlCore {
    pub(crate) fn new() -> Self {
        Self {
            value: StringField::from_owned(ak::Utf16String::default()),
            flags: Cell::new(0),
            selection_direction: Cell::new(SELECTION_DIRECTION_NONE),
            selection_end_affinity: Cell::new(TEXT_AFFINITY_DOWNSTREAM),
            selection_start: Cell::new(0),
            selection_end: Cell::new(0),
            line_move_inline_coordinate: Cell::new(0),
            text_node: NodeMember::null(),
            has_scheduled_selectionchange_event: Cell::new(false),
        }
    }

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
        // SAFETY: Nothing borrows the code units of the string across a call that sets the value.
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
    invalidate_after_validity_change(main_thread, text_control);
}

/// The relevant value of `text_control`.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
pub(crate) fn relevant_value(main_thread: &mut MainThread<'_>, text_control: NodeRef) -> ak::Utf16String {
    if text_control.class_id() == NodeClassId::HTMLTextAreaElement {
        return html_text_area_element::api_value(text_control);
    }

    // AD-HOC: If a text node is present, use that as the raw text buffer, so that it can differ from the sanitized or
    //         canonicalized value.
    if let Some(text_node) = text_node(&text_control) {
        return text_node.read(main_thread).data().to_utf16_string();
    }
    input_state::value(main_thread, text_control)
}

/// The length of the relevant value of `text_control`, which only a value that C++ works out needs a copy of.
pub(crate) fn relevant_value_length(main_thread: &mut MainThread<'_>, text_control: NodeRef) -> usize {
    if text_control.class_id() == NodeClassId::HTMLTextAreaElement {
        return html_text_area_element::api_value_length(text_control);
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
        html_text_area_element::replace_range_of_api_value(main_thread, text_control, offset, count, replacement);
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
    let data_string = crate::dom::strings::BorrowedString::of(data);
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
    invalidate_after_validity_change(main_thread, text_control);
}

/// What changing the relevant value of `text_control` does to its selection and its directionality.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
pub(crate) fn relevant_value_was_changed(main_thread: &mut MainThread<'_>, text_control: NodeRef) {
    if crate::html::directionality::has_auto_directionality(main_thread, text_control) {
        language_inputs::invalidate_style_after_directionality_change(main_thread, text_control);
    }

    let core = text_control_core(&text_control);
    core.set(TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE, false);

    // 1. If the element has a selection:
    // 1. If the start of the selection is now past the end of the relevant value, set it to the end of the relevant
    //    value.
    // 2. If the end of the selection is now past the end of the relevant value, set it to the end of the relevant
    //    value.
    // 3. If the user agent does not support empty selection, and both the start and end of the selection are now
    //    pointing to the end of the relevant value, then instead set the element's text entry cursor position to
    //    the end of the relevant value, removing any selection.
    // NOTE: We support empty selections.
    // 2. Otherwise, the element must have a text entry cursor position position. If it is now past the end of the
    //    relevant value, set it to the end of the relevant value.
    // NB: A collapsed selection stores the cursor position in both offsets. Clamp each offset independently
    //     so this also handles backward selections.
    let start = core.selection_start.get();
    let end = core.selection_end.get();
    if start == 0 && end == 0 {
        return;
    }
    let length = u32::try_from(relevant_value_length(main_thread, text_control)).unwrap_or(u32::MAX);
    if start > length {
        core.selection_start.set(length);
    }
    if end > length {
        core.selection_end.set(length);
    }
}

fn is_focused(text_control: NodeRef) -> bool {
    text_control.document().document_core().focused_area() == Some(text_control)
}

/// Scrolls the cursor of `text_control` into view in the text control only.
fn scroll_cursor_into_view(main_thread: &mut MainThread<'_>, text_control: NodeRef) {
    text_control_core(&text_control).set(TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL, false);
    let Some(text_node) = text_node(&text_control) else {
        return;
    };
    let core = text_control_core(&text_control);
    // https://drafts.csswg.org/css-ui-4/#input-rules
    // * The content is clipped in the block direction to the padding edge
    let scroll_block_axis = !text_control.class_id().is_a(NodeClassId::HTMLInputElement);
    scroll_text_offset_into_view(
        main_thread,
        text_node,
        core.selection_end.get(),
        core.selection_end_affinity.get() == TEXT_AFFINITY_DOWNSTREAM,
        scroll_block_axis,
    );
}

// INTEROP: Other engines also bring the cursor into view in the scrolling boxes around the text control when the user
//          edits it, as near as it takes and respecting their scroll padding.
fn reveal_cursor_in_scrolling_boxes(main_thread: &mut MainThread<'_>, text_control: NodeRef) {
    // NB: A control that lost focus during the edit leaves the scrolling boxes to the control that took it.
    if !is_focused(text_control) {
        return;
    }
    let Some(text_node) = text_node(&text_control).filter(|text_node| text_node.is_connected()) else {
        return;
    };
    let offset = text_control_core(&text_control).selection_end.get();
    let length = text_node.read(main_thread).length();
    let offset = offset.min(u32::try_from(length).unwrap_or(u32::MAX));
    (scroll_hooks::hooks().scroll_caret_into_view)(text_node.cell(), offset);
}

/// Reveals the cursor of `text_control` after the user edited its value.
pub(crate) fn reveal_cursor_after_edit(main_thread: &mut MainThread<'_>, text_control: NodeRef) {
    let core = text_control_core(&text_control);
    // NB: Only the focused text control reveals its cursor in the rendering update, so a control that lost focus during
    //     the edit reveals it right away.
    if core.has(TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE) && is_focused(text_control) {
        core.set(TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL, true);
        return;
    }
    scroll_cursor_into_view(main_thread, text_control);
    reveal_cursor_in_scrolling_boxes(main_thread, text_control);
}

// NB: Edits that script makes with execCommand() reveal the cursor in the next rendering update instead of right away,
//     so that a run of them lays out the text control once instead of after each edit. A pending reveal is made right
//     away if the control loses focus or script moves its selection before that rendering update.
fn reveal_cursor_if_pending(main_thread: &mut MainThread<'_>, text_control: NodeRef) {
    if !text_control_core(&text_control).has(TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL) {
        return;
    }
    scroll_cursor_into_view(main_thread, text_control);
    reveal_cursor_in_scrolling_boxes(main_thread, text_control);
}

/// See [`reveal_cursor_if_pending`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_text_control_reveal_cursor_if_pending(text_control: EntryNode<'_>) {
    let (mut main_thread, text_control) = text_control.enter();
    reveal_cursor_if_pending(&mut main_thread, text_control);
}

pub(crate) fn reveal_cursor_in_control_if_pending(main_thread: &mut MainThread<'_>, text_control: NodeRef) {
    // NB: A control losing focus is still the focused area while it does, so it reveals its cursor in itself only and
    //     leaves the scrolling boxes around it to the control taking focus.
    if text_control_core(&text_control).has(TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL) {
        scroll_cursor_into_view(main_thread, text_control);
    }
}

/// Reveals the cursor of `text_control` that an earlier execCommand() edit left for the next rendering update, unless
/// execCommand() is making edits right now.
fn reveal_cursor_if_pending_and_immediate(main_thread: &mut MainThread<'_>, text_control: NodeRef) {
    if !text_control_core(&text_control).has(TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE) {
        reveal_cursor_if_pending(main_thread, text_control);
    }
}

/// Responds to a change of the selection of `text_control` that `source` made.
pub(crate) fn selection_was_changed(main_thread: &mut MainThread<'_>, text_control: NodeRef, source: SelectionSource) {
    schedule_a_selectionchange_event(main_thread, text_control);
    if source == SelectionSource::Ui
        && text_control.class_id() == NodeClassId::HTMLInputElement
        && input_state::is_open(text_control)
        && accepts_multiple_email_addresses(main_thread, text_control)
    {
        show_data_list_suggestions(main_thread, text_control);
    }

    hooks::accessibility_tree_changed(main_thread, text_control);

    let document = text_control.document();
    if document
        .document_core()
        .has_style_flag(DOCUMENT_STYLE_EDITING_FOLLOWS_CARET)
    {
        let tasks = document_editing::did_change_selection(document);
        page::queue_editing_tasks(document, tasks);
    }

    // NB: Layout may be stale here. The render state finds the text's box as it applies the repaint, so the change
    //     reads nothing of it.
    let Some(text_node) = text_node(&text_control) else {
        return;
    };
    if !text_node.read(main_thread).core().has_layout_box() {
        return;
    }

    let core = text_control_core(&text_control);
    if core.selection_start.get() == core.selection_end.get() {
        document.document_core().reset_cursor_blink_cycle();
    }
    set_needs_repaint(main_thread, text_node);

    // AD-HOC: Only scroll the cursor into view for UI-driven selection changes (like keyboard input). Programmatic
    //         changes (input.value, setSelectionRange) do not cause the cursor to scroll into view. This matches the
    //         behavior of other browsers.
    if source == SelectionSource::Ui
        && hooks::text_control_step(
            main_thread,
            text_control,
            TextControlStep::UserSelectionScrollsCursorIntoView,
        )
    {
        scroll_cursor_into_view(main_thread, text_control);
    }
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
    // OPTIMIZATION: A range ending at zero is empty regardless of the value length.
    let mut new_selection_end = if end == 0 {
        0
    } else {
        end.min(u32::try_from(relevant_value_length(main_thread, text_control)).unwrap_or(u32::MAX))
    };

    //    If end is less than or equal to start, then the start of the selection and the end of the selection must both
    //    be placed immediately before the character with offset end. In UAs where there is no concept of an empty
    //    selection, this must set the cursor to be just before the character with offset end.
    let mut new_selection_start = start.min(new_selection_end);

    // NB: The core holds the anchor and the focus of the selection. The focus of a backward selection is its start, so
    //     that the user extends it from there.
    if direction == SELECTION_DIRECTION_BACKWARD {
        core::mem::swap(&mut new_selection_start, &mut new_selection_end);
    }

    let core = text_control_core(&text_control);
    if source == SelectionSource::Dom && text_control.document().document_core().focused_area() == Some(text_control) {
        crate::editing::document_editing::ensure_editing(&text_control.document())
            .focused_control_selection_set_by_script
            .set(true);
    }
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
        if fire_select_event {
            queue_an_element_task(
                main_thread,
                text_control,
                TaskSource::UserInteraction,
                |main_thread, text_control| {
                    fire_an_event(main_thread, text_control, SELECT, EVENT_INIT_BUBBLES);
                },
            );
        }

        // NB: A selection change ends typing coalescence in the editing history, unless it was made by the recorded
        //     edit itself or by history application.
        history::selection_changed(main_thread, text_control.document());

        selection_was_changed(main_thread, text_control, source);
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
pub(crate) fn is_input_without(text_control: NodeRef, fact: u32) -> bool {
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
    focus(
        main_thread,
        text_control,
        ScrollIntoViewOnFocus::No,
        RequestedFocusVisibility::Unspecified,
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

/// The text control that is the active element of `document`, if one is.
/// https://html.spec.whatwg.org/multipage/interaction.html#dom-documentorshadowroot-activeelement
pub(crate) fn active_text_control(document: NodeRef) -> Option<NodeRef> {
    // 1. Let candidate be this's node document's focused area's DOM anchor.
    // 2. Set candidate to the result of retargeting candidate against this.
    let candidate = retarget_node(focused_area(document)?, document);
    // 3. If candidate's root is not this, then return null.
    // 4. If candidate is not a Document object, then return candidate.
    (is_text_control(&candidate) && candidate.root() == document).then_some(candidate)
}

/// The selected text of the text control that is the active element of `document`, if one is and has selected text.
/// https://w3c.github.io/selection-api/#dom-selection-stringifier
pub(crate) fn selected_text_of_active_text_control(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
) -> Option<ak::Utf16String> {
    // FIXME: According to https://bugzilla.mozilla.org/show_bug.cgi?id=85686#c69,
    //        sometimes you want the selection from a previously focused form text, probably
    //        when a button or context menu has temporarily stolen focus but page scripts
    //        still expect window.getSelection() to have the goodies.
    selected_text_for_stringifier(main_thread, active_text_control(document)?)
}

/// The selected text of `text_control`, as the stringifier of the selection has it where the element is active, or
/// none where it has no selected text to show.
/// https://w3c.github.io/selection-api/#dom-selection-stringifier
fn selected_text_for_stringifier(main_thread: &mut MainThread<'_>, text_control: NodeRef) -> Option<ak::Utf16String> {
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

/// The relevant value of `text_control`, an input or textarea element, which passes to the caller as a raw reference,
/// for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_text_control_relevant_value(text_control: EntryNode<'_>) -> usize {
    let (mut main_thread, text_control) = text_control.enter();
    relevant_value(&mut main_thread, text_control).into_raw()
}

/// Sets the selection range of `text_control`, an input or textarea element, where `has_start` and `has_end` say
/// whether `start` and `end` are given, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_text_control_set_the_selection_range(
    text_control: EntryNode<'_>,
    has_start: bool,
    start: u32,
    has_end: bool,
    end: u32,
    direction: u8,
    source: SelectionSource,
) {
    let (mut main_thread, text_control) = text_control.enter();
    set_the_selection_range(
        &mut main_thread,
        text_control,
        has_start.then_some(start),
        has_end.then_some(end),
        direction,
        source,
    );
}
