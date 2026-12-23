/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2024, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The textarea element, https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element
//!
//! A textarea element keeps its raw value in its TextControlCore, see html/text_control.rs, and its API value, where
//! that differs from the raw value, in its TextAreaCore, along with the value before the first user edit that no change
//! event has committed yet, and the parts of the shadow tree that shows the value.

use crate::dom::dispatch::{CHANGE, EVENT_INIT_BUBBLES, fire_an_event};
use crate::editing::history::forget_steps_for;
use ak::Utf16StringUnits;
use core::mem::offset_of;
use libgc_api::Trace;
use libwebcommon_rust::infra::strings::normalize_newlines;

use crate::dom::character_data;
use crate::dom::clone::CloneError;
use crate::dom::clone::Cloning;
use crate::dom::cssom_view;
use crate::dom::element::as_element;
use crate::dom::element_factory;
use crate::dom::element_factory::CreatedElementName;
use crate::dom::element_objects::HTML_ELEMENT_PAYLOAD_OFFSET;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::element_steps::ChildrenChangeKind;
use crate::dom::hooks;
use crate::dom::hooks::FocusStep;
use crate::dom::hooks::TextControlStep;
use crate::dom::layout_invalidation::LayoutUpdateReason;
use crate::dom::layout_invalidation::set_needs_layout_update;
use crate::dom::layout_invalidation::set_needs_repaint;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_interface::string_replace_all;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::queries::child_text_content;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::dom::strings::equals_ignoring_ascii_case;
use crate::dom::strings::units_equal_ascii;
use crate::html::constraint_validation::VALIDITY_STOP_AT_FIRST;
use crate::html::constraint_validation::VALIDITY_TOO_LONG;
use crate::html::constraint_validation::VALIDITY_TOO_SHORT;
use crate::html::constraint_validation::VALIDITY_VALUE_MISSING;
use crate::html::form_controls::is_disabled_form_control;
use crate::html::form_controls::non_negative_attribute;
use crate::html::html_element::set_attribute_value;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::has_attribute;
use crate::html::select_rendering::append;
use crate::html::text_control::SELECTION_DIRECTION_NONE;
use crate::html::text_control::SelectionSource;
use crate::html::text_control::TEXT_AREA_API_VALUE_DIFFERS;
use crate::html::text_control::TEXT_AREA_HAS_UNCOMMITTED_USER_EDIT;
use crate::html::text_control::TEXT_CONTROL_CORE_OFFSET;
use crate::html::text_control::TEXT_CONTROL_DIRTY_VALUE;
use crate::html::text_control::TEXT_CONTROL_USER_VALIDITY;
use crate::html::text_control::TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT;
use crate::html::text_control::TextControlCore;
use crate::html::text_control::relevant_value_was_changed;
use crate::html::text_control::set_text_node;
use crate::html::text_control::set_text_node_data;
use crate::html::text_control::set_the_selection_range;
use crate::html::text_control::set_value_was_last_changed_by_user_edit;
use crate::html::text_control::text_control_core;
use crate::html::text_control::text_node;
use crate::html::text_control_editing::web_authentication_field_received_focus;
use crate::layout::query::inline_cursor::InlineCursor;
use crate::render_state::ScriptForcedRead;
use crate::selection::core::remove_all_ranges_of;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

#[derive(Trace)]
#[repr(C)]
pub struct TextAreaPayload {
    control: TextControlCore,
    area: TextAreaCore,
}

const _: () = assert!(HTML_ELEMENT_PAYLOAD_OFFSET + offset_of!(TextAreaPayload, control) == TEXT_CONTROL_CORE_OFFSET);

impl RustPayload for TextAreaPayload {
    const NAME: &'static str = "HTMLTextAreaElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            control: TextControlCore::new(),
            area: TextAreaCore {
                api_value: StringField::from_owned(ak::Utf16String::default()),
                value_before_first_user_edit: StringField::from_owned(ak::Utf16String::default()),
                inner_text_element: NodeMember::null(),
                placeholder_element: NodeMember::null(),
                placeholder_text_node: NodeMember::null(),
            },
        }
    }

    fn release(&self) {
        // SAFETY: Nothing reads the strings of an element that is being destroyed.
        unsafe {
            drop(self.control.value.take());
            drop(self.area.api_value.take());
            drop(self.area.value_before_first_user_edit.take());
        }
    }
}

pub(crate) static PAYLOAD: PayloadClass = payload_class::<TextAreaPayload>();

#[derive(Trace)]
#[repr(C)]
struct TextAreaCore {
    /// The API value of the element where it differs from its raw value, which TEXT_AREA_API_VALUE_DIFFERS tells, and
    /// the empty string otherwise.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-api-value
    #[gc(untraced = "a string holds no cells")]
    api_value: StringField,
    /// The API value of the element before the first user edit that no change event has committed yet, where
    /// TEXT_AREA_HAS_UNCOMMITTED_USER_EDIT tells that there is one, and the empty string otherwise.
    #[gc(untraced = "a string holds no cells")]
    value_before_first_user_edit: StringField,
    /// The parts of the shadow tree of the element: the element that holds its text node, and the element and the text
    /// node that show its placeholder.
    inner_text_element: NodeMember,
    placeholder_element: NodeMember,
    placeholder_text_node: NodeMember,
}

/// The TextAreaCore of `text_area`, a textarea element.
#[inline(always)]
fn text_area_core(text_area: &NodeRef) -> &TextAreaCore {
    assert_eq!(text_area.class_id(), NodeClassId::HTMLTextAreaElement);
    // SAFETY: The payload of a textarea element is a TextAreaPayload.
    &unsafe { text_area.payload::<TextAreaPayload>() }.area
}

impl TextAreaCore {
    /// Sets the API value to `value`.
    #[inline(always)]
    fn replace_api_value(&self, value: ak::Utf16String) {
        // SAFETY: Nothing borrows the code units of the string across a call that sets the value.
        unsafe { self.api_value.replace(value) };
    }

    /// Sets the value before the first uncommitted user edit to `value`, and answers the value it replaced.
    #[inline(always)]
    fn replace_value_before_first_user_edit(&self, value: ak::Utf16String) -> ak::Utf16String {
        // SAFETY: Nothing borrows the code units of the string across a call that sets the value.
        unsafe { self.value_before_first_user_edit.replace(value) }
    }
}

/// Takes the value of `text_area` before the first user edit that no change event has committed yet, if it has such an
/// edit, which it no longer has after this.
fn take_value_before_first_user_edit(text_area: NodeRef) -> Option<ak::Utf16String> {
    let core = text_control_core(&text_area);
    if !core.has(TEXT_AREA_HAS_UNCOMMITTED_USER_EDIT) {
        return None;
    }
    core.set(TEXT_AREA_HAS_UNCOMMITTED_USER_EDIT, false);
    Some(text_area_core(&text_area).replace_value_before_first_user_edit(ak::Utf16String::default()))
}

/// Notes that a user edit changed the value of `text_area` from `previous_value`, so that it has a pending change.
pub(crate) fn record_user_edit(text_area: NodeRef, previous_value: &ak::Utf16String) {
    // NB: set_range_text() already updated the raw value, so callers supply the pre-edit value.
    // NB: An edit that brings the value back to what it was is still interaction, so the pending edit stays.
    let core = text_control_core(&text_area);
    if core.has(TEXT_AREA_HAS_UNCOMMITTED_USER_EDIT) {
        return;
    }
    core.set(TEXT_AREA_HAS_UNCOMMITTED_USER_EDIT, true);
    text_area_core(&text_area).replace_value_before_first_user_edit(previous_value.clone());
}

/// What a textarea element does with the user edit that no change event has committed yet as it loses focus.
fn commit_user_edit(main_thread: &mut MainThread<'_>, text_area: NodeRef) {
    // NB: Consume the pending edit before dispatch, including removal, so reentrant focus changes cannot commit it again.
    let Some(value_before_first_user_edit) = take_value_before_first_user_edit(text_area) else {
        return;
    };
    if !text_area.is_connected() {
        return;
    }

    // INTEROP: The spec never sets the user validity of a textarea, but other engines count any edit that the user
    //          made as interaction, even one that left the value as it was, like they do for an input element.
    crate::html::text_control::set_user_validity(main_thread, text_area, true);
    if value_before_first_user_edit == api_value(text_area) {
        return;
    }

    // The change event fires when the value is committed, if that makes sense for the control,
    // or else when the control loses focus
    fire_an_event(main_thread, text_area, CHANGE, EVENT_INIT_BUBBLES);
}

/// https://w3c.github.io/webdriver/#dfn-clear-algorithm
pub(crate) fn clear_algorithm(main_thread: &mut MainThread<'_>, text_area: NodeRef) {
    let core = text_control_core(&text_area);

    // The clear algorithm for textarea elements is to set the dirty value flag back to false,
    core.set(TEXT_CONTROL_DIRTY_VALUE, false);

    // and set the raw value of element to an empty string.
    if !core.has(TEXT_AREA_HAS_UNCOMMITTED_USER_EDIT) {
        record_user_edit(text_area, &api_value(text_area));
    }
    set_raw_value(
        main_thread,
        text_area,
        ak::Utf16String::default(),
        CarriageReturns::Absent,
    );
    if text_area_core(&text_area)
        .value_before_first_user_edit
        .to_utf16_string()
        == api_value(text_area)
    {
        take_value_before_first_user_edit(text_area);
    }
    show_value(main_thread, text_area);

    // Unlike their associated reset algorithms, changes made to form controls as part of these algorithms do count as
    // changes caused by the user (and thus, e.g. do cause input events to fire).
    text_area_step(main_thread, text_area, TextAreaStep::FireClearInputEvent);
}

const CR: u16 = b'\r' as u16;
const LF: u16 = b'\n' as u16;

/// https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:concept-fe-api-value-3
pub(crate) fn api_value(text_area: NodeRef) -> ak::Utf16String {
    // The algorithm for obtaining the element's API value is to return the element's raw value, with newlines
    // normalized.
    // OPTIMIZATION: The element keeps the API value where it differs from the raw value, which it only does where the
    //               raw value holds a CR.
    let core = text_control_core(&text_area);
    if core.has(TEXT_AREA_API_VALUE_DIFFERS) {
        return text_area_core(&text_area).api_value.to_utf16_string();
    }
    core.value()
}

/// Mints the forced read of the value of a textarea element, which reads where its rendering wraps its text.
pub(crate) struct FormValueEntry {
    _private: (),
}

/// The value of `text_area`, which every textarea element has.
#[expect(
    clippy::unnecessary_wraps,
    reason = "the element steps table takes the optional value"
)]
pub(crate) fn form_value(main_thread: &mut MainThread<'_>, text_area: NodeRef) -> Option<ak::Utf16String> {
    Some(value(main_thread, text_area))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:concept-fe-value
fn value(main_thread: &mut MainThread<'_>, text_area: NodeRef) -> ak::Utf16String {
    // The element's value is defined to be the element's API value with the textarea wrapping transformation applied.
    // The textarea wrapping transformation is the following algorithm, as applied to a string:

    // 1. If the element's wrap attribute is in the Hard state, insert U+000A LINE FEED (LF) characters into the string
    //    using an implementation-defined algorithm so that each line has no more than character width characters. For
    //    the purposes of this requirement, lines are delimited by the start of the string, the end of the string, and
    //    U+000A LINE FEED (LF) characters.
    let wraps_hard = attribute(as_element(main_thread, text_area), ak::fly_string_raw!("wrap"))
        .is_some_and(|wrap| equals_ignoring_ascii_case(wrap.units(), Utf16StringUnits::Ascii(b"hard")));
    let Some(text_node) = text_node(&text_area).filter(|_| wraps_hard) else {
        return api_value(text_area);
    };

    // AD-HOC: The line feeds go where the rendering wraps the text, rather than after every character width
    //         characters. So, a CSS width decides where they go, and a textarea whose rendering doesn't wrap its text,
    //         or that isn't rendered at all, gets none.
    text_area_step(main_thread, text_area, TextAreaStep::UpdateLayoutForHardWrap);
    let Some(host) = cssom_view::host_of(main_thread, text_node) else {
        return api_value(text_area);
    };
    let Some(row) = cssom_view::layout_node(main_thread, host, text_node) else {
        return api_value(text_area);
    };
    let forced_read = ScriptForcedRead::at_script_entry(&FormValueEntry { _private: () });
    let lines = host.read_rows(forced_read, false, |rows| InlineCursor::new(rows).lines_of_text(row));
    let lines: Vec<_> = lines.into_iter().filter(|line| line.has_fragments).collect();

    // NB: The text node holds the raw value. A line starts a line of the value itself when a CR or an LF comes between
    //     the end of the line before it and its start, even when the rendering collapsed white space around that line
    //     break. Only the other lines start where the rendering wrapped the text, and the first line follows no wrap.
    let raw_value = text_node.read(main_thread).data().to_utf16_string();
    let raw_value = raw_value.to_utf16();
    let value_length = raw_value.len();
    let follows_line_break = |previous_line_end: usize, line_start: usize| {
        raw_value[previous_line_end.min(line_start - 1)..line_start]
            .iter()
            .any(|&code_unit| code_unit == CR || code_unit == LF)
    };

    let mut wrapped = Vec::with_capacity(value_length + lines.len());
    let mut copied_up_to = 0;
    for (index, line) in lines.iter().enumerate().skip(1) {
        let line_start = line.start_offset;
        if line_start <= copied_up_to
            || line_start > value_length
            || follows_line_break(lines[index - 1].end_offset, line_start)
        {
            continue;
        }
        wrapped.extend_from_slice(&raw_value[copied_up_to..line_start]);
        wrapped.push(LF);
        copied_up_to = line_start;
    }
    wrapped.extend_from_slice(&raw_value[copied_up_to..]);
    normalize_newlines(&wrapped)
}

/// The length of the API value of `text_area`.
pub(crate) fn api_value_length(text_area: NodeRef) -> usize {
    let core = text_control_core(&text_area);
    if core.has(TEXT_AREA_API_VALUE_DIFFERS) {
        return text_area_core(&text_area).api_value.units().len();
    }
    core.value.units().len()
}

/// What the caller that sets a raw value knows of the carriage returns in it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CarriageReturns {
    /// The value may hold a CR.
    Possible,
    /// The value holds no CR, so it is its own API value.
    Absent,
}

/// Whether `units` hold a CR.
fn hold_carriage_return(units: &ak::Utf16StringUnits<'_>) -> bool {
    match units {
        ak::Utf16StringUnits::Utf16(units) => units.contains(&CR),
        ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => units.contains(&b'\r'),
    }
}

/// Sets the raw value of `text_area` to `value`.
/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-textarea-raw-value
fn set_raw_value(
    main_thread: &mut MainThread<'_>,
    text_area: NodeRef,
    value: ak::Utf16String,
    carriage_returns: CarriageReturns,
) {
    let core = text_control_core(&text_area);
    // OPTIMIZATION: An edit sets the raw value to the data of the text node, which is the string that the raw value
    //               already is where the element showed its value there, so there is nothing to work out again.
    if value.raw_identity() == core.value.raw() {
        return;
    }
    debug_assert!(carriage_returns == CarriageReturns::Possible || !hold_carriage_return(&value.as_units()));
    let api_value = if carriage_returns == CarriageReturns::Possible && hold_carriage_return(&value.as_units()) {
        Some(match value.as_units() {
            ak::Utf16StringUnits::Utf16(units) => normalize_newlines(units),
            ak::Utf16StringUnits::Ascii(_) | ak::Utf16StringUnits::Latin1(_) => normalize_newlines(&value.to_utf16()),
        })
    } else {
        None
    };
    let old_value = core.replace_value(value);
    core.set(TEXT_AREA_API_VALUE_DIFFERS, api_value.is_some());
    text_area_core(&text_area).replace_api_value(api_value.unwrap_or_default());
    if core.value != old_value {
        relevant_value_was_changed(main_thread, text_area);
    }
}

/// Sets the raw value of `text_area` to `data`, the data of its text node, which a user edit changed.
pub(crate) fn set_raw_value_to_edited_data(
    main_thread: &mut MainThread<'_>,
    text_area: NodeRef,
    data: ak::Utf16String,
) {
    set_raw_value(main_thread, text_area, data, CarriageReturns::Possible);
}

/// The steps of the value setter but the last: sets the raw value and the dirty value flag, and shows the value.
/// Answers whether the API value changed.
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
fn replace_value(
    main_thread: &mut MainThread<'_>,
    text_area: NodeRef,
    value: ak::Utf16String,
    carriage_returns: CarriageReturns,
) -> bool {
    // 1. Let oldAPIValue be this element's API value.
    let old_api_value = api_value(text_area);

    // 2. Set this element's raw value to the new value.
    set_raw_value(main_thread, text_area, value, carriage_returns);

    // 3. Set this element's dirty value flag to true.
    text_control_core(&text_area).set(TEXT_CONTROL_DIRTY_VALUE, true);
    if api_value(text_area) == old_api_value {
        return false;
    }
    // AD-HOC: Changing the value may change which validity pseudo-classes match.
    hooks::invalidate_style_after_validity_change(main_thread, text_area);
    show_value(main_thread, text_area);
    text_area_step(
        main_thread,
        text_area,
        TextAreaStep::InvalidateStyleAfterPlaceholderShownChange,
    );
    true
}

/// Replaces `count` code units of the API value of `text_area` from `offset` on with `replacement`, and sets the value
/// to the outcome, as [`replace_value`] does. Answers whether the API value changed.
pub(crate) fn replace_range_of_api_value(
    main_thread: &mut MainThread<'_>,
    text_area: NodeRef,
    offset: usize,
    count: usize,
    replacement: &ak::Utf16StringUnits<'_>,
) -> bool {
    let old_api_value = api_value(text_area);
    let value = character_data::replaced_data(&old_api_value.as_units(), offset, count, replacement);
    drop(old_api_value);

    // OPTIMIZATION: The API value holds no CR, so the new value only holds one where the replacement does. This spares
    //               a search of the whole new value.
    let carriage_returns = if hold_carriage_return(replacement) {
        CarriageReturns::Possible
    } else {
        CarriageReturns::Absent
    };
    replace_value(main_thread, text_area, value, carriage_returns)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
pub(crate) fn set_value(main_thread: &mut MainThread<'_>, text_area: NodeRef, value: ak::Utf16String) {
    set_value_was_last_changed_by_user_edit(main_thread, text_area, false);
    if !replace_value(main_thread, text_area, value, CarriageReturns::Possible) {
        return;
    }
    // INTEROP: Browsers forget the undo history of a text control when a script changes its value.
    forget_steps_for(main_thread, text_area);

    // 4. If the new API value is different from oldAPIValue, then move the text entry cursor position to the end of
    //    the text control, unselecting any selected text and resetting the selection direction to "none".
    // NB: A textarea without a text node still has a selection, so this also applies to it.
    let end_of_text_control = match text_node(&text_area) {
        Some(text_node) => text_node.read(main_thread).data().units().len(),
        None => api_value_length(text_area),
    };
    // NB: The length truncates to the width of the offsets, as it did in C++.
    #[expect(clippy::cast_possible_truncation, reason = "the offsets are 32 bits wide")]
    let end_of_text_control = end_of_text_control as u32;
    set_the_selection_range(
        main_thread,
        text_area,
        Some(end_of_text_control),
        Some(end_of_text_control),
        SELECTION_DIRECTION_NONE,
        SelectionSource::ValueChange,
    );
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
pub(crate) fn default_value(main_thread: &MainThread<'_>, text_area: NodeRef) -> ak::Utf16String {
    // The defaultValue attribute's getter must return the element's child text content.
    child_text_content(main_thread, text_area)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
pub(crate) fn set_default_value(
    main_thread: &mut MainThread<'_>,
    text_area: NodeRef,
    value: BorrowedString,
    list: &mut RootedNodes<'_>,
) {
    // The defaultValue attribute's setter must string replace all with the given value within this element.
    string_replace_all(main_thread, text_area, value, list);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-textlength
pub(crate) fn text_length(text_area: NodeRef) -> u32 {
    // The textLength IDL attribute must return the length of the element's API value.
    u32::try_from(api_value(text_area).length_in_code_units()).unwrap_or(u32::MAX)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:concept-form-reset-control
pub(crate) fn reset_algorithm(main_thread: &mut MainThread<'_>, text_area: NodeRef) {
    let core = text_control_core(&text_area);

    // The reset algorithm for textarea elements is to set the user validity to false, the dirty value flag back to
    // false,
    core.set(TEXT_CONTROL_USER_VALIDITY, false);
    core.set(TEXT_CONTROL_DIRTY_VALUE, false);
    set_value_was_last_changed_by_user_edit(main_thread, text_area, false);
    take_value_before_first_user_edit(text_area);

    // and the raw value to its child text content.
    let value = child_text_content(main_thread, text_area);
    set_raw_value(main_thread, text_area, value, CarriageReturns::Possible);

    // AD-HOC: Resetting may change the value and the user validity, affecting which validity pseudo-classes match.
    hooks::invalidate_style_after_validity_change(main_thread, text_area);
    show_value(main_thread, text_area);
}

/// https://html.spec.whatwg.org/multipage/forms.html#the-textarea-element:concept-node-clone-ext
#[expect(
    clippy::unnecessary_wraps,
    reason = "the element steps table takes cloning steps that can fail"
)]
pub(crate) fn cloning_steps(
    _: &mut MainThread<'_>,
    _: &mut Cloning<'_>,
    node: NodeRef,
    copy: NodeRef,
    _: bool,
    _: &mut RootedNodes<'_>,
) -> Result<(), CloneError> {
    // The cloning steps for textarea elements given node, copy, and subtree are to propagate the raw value and dirty
    // value flag from node to copy.
    // NB: Whether a user edit changed the value last goes along with the dirty value flag, and the API value along with
    //     the raw value.
    const PROPAGATED_FLAGS: u16 =
        TEXT_CONTROL_DIRTY_VALUE | TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT | TEXT_AREA_API_VALUE_DIFFERS;
    let node_core = text_control_core(&node);
    let copy_core = text_control_core(&copy);
    copy_core.replace_value(node_core.value());
    text_area_core(&copy).replace_api_value(text_area_core(&node).api_value.to_utf16_string());
    copy_core
        .flags
        .set((copy_core.flags.get() & !PROPAGATED_FLAGS) | (node_core.flags.get() & PROPAGATED_FLAGS));
    Ok(())
}

/// See HTML/HTMLTextAreaElement.cpp.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum TextAreaStep {
    InvalidateStyleAfterPlaceholderShownChange,
    FireClearInputEvent,
    UpdateLayoutForHardWrap,
}

unsafe extern "C" {
    fn web_html_text_area_step(text_area: RawNodeRef, step: TextAreaStep);
}

/// Runs script for FireClearInputEvent, and no script for the other steps.
fn text_area_step(_: &mut MainThread<'_>, text_area: NodeRef, step: TextAreaStep) {
    // SAFETY: The element is live.
    unsafe { web_html_text_area_step(text_area, step) };
}

/// https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-textarea-element
/// https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
/// https://html.spec.whatwg.org/multipage/semantics-other.html#concept-element-disabled
pub(crate) fn is_focusable(main_thread: &mut MainThread<'_>, text_area: NodeRef) -> bool {
    !is_disabled_form_control(main_thread, text_area)
        && hooks::focus_step(
            main_thread,
            text_area,
            FocusStep::MeetsFocusableAreaRenderingRequirements,
        )
        .0
}

pub(crate) fn focus_change_steps(main_thread: &mut MainThread<'_>, text_area: NodeRef, has_focus: bool) {
    if has_focus {
        let given_by_user = hooks::focus_step(main_thread, text_area.document(), FocusStep::FocusWasGivenByUser).0;
        web_authentication_field_received_focus(main_thread, text_area, given_by_user);

        if text_node(&text_area).is_none() {
            return;
        }
        repaint_text(main_thread, text_area);
        remove_all_ranges_of(main_thread, text_area.document());
        return;
    }

    hooks::text_control_step(
        main_thread,
        text_area,
        TextControlStep::RevealCursorInControlIfPending,
        false,
        SelectionSource::Ui,
    );
    repaint_text(main_thread, text_area);
    commit_user_edit(main_thread, text_area);
}

fn repaint_text(main_thread: &mut MainThread<'_>, text_area: NodeRef) {
    let placeholder_text_node = part(&text_area_core(&text_area).placeholder_text_node);
    for node in [text_node(&text_area), placeholder_text_node].into_iter().flatten() {
        set_needs_repaint(main_thread, node);
    }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:concept-fe-mutable
pub(crate) fn is_mutable(main_thread: &MainThread<'_>, text_area: NodeRef) -> bool {
    // A textarea element is mutable if it is neither disabled nor has a readonly attribute specified.
    !is_disabled_form_control(main_thread, text_area)
        && !has_attribute(as_element(main_thread, text_area), ak::fly_string_raw!("readonly"))
}

/// What `text_area` is suffering from among the VALIDITY_* bits in `wanted` of html/constraint_validation.rs.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#definitions
pub(crate) fn validity_flags(main_thread: &MainThread<'_>, text_area: NodeRef, wanted: u16) -> u16 {
    let core = text_control_core(&text_area);
    let element = as_element(main_thread, text_area);
    let mut flags = 0;

    // https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element%3Asuffering-from-being-missing
    // If the element has its required attribute specified, and the element is mutable, and the element's value is the
    // empty string, then the element is suffering from being missing.
    if wanted & VALIDITY_VALUE_MISSING != 0
        && has_attribute(element, ak::fly_string_raw!("required"))
        && core.value.is_empty()
        && is_mutable(main_thread, text_area)
    {
        flags |= VALIDITY_VALUE_MISSING;
    }

    if wanted & (VALIDITY_TOO_LONG | VALIDITY_TOO_SHORT) == 0
        || (wanted & VALIDITY_STOP_AT_FIRST != 0 && flags != 0)
        || !core.has(TEXT_CONTROL_DIRTY_VALUE)
        || !core.has(TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT)
    {
        return flags;
    }
    let length = i64::try_from(api_value(text_area).length_in_code_units()).unwrap_or(i64::MAX);

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#limiting-user-input-length:-the-maxlength-attribute
    // Constraint validation: If an element has a maximum allowed value length, its dirty value flag is true, its value
    // was last changed by a user edit (as opposed to a change made by a script), and the length of the element's API
    // value is greater than the element's maximum allowed value length, then the element is suffering from being too
    // long.
    if wanted & VALIDITY_TOO_LONG != 0 {
        let maximum_length = non_negative_attribute(element, ak::fly_string_raw!("maxlength"));
        if maximum_length >= 0 && length > maximum_length {
            flags |= VALIDITY_TOO_LONG;
        }
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#setting-minimum-input-length-requirements:-the-minlength-attribute
    // Constraint validation: If an element has a minimum allowed value length, its dirty value flag is true, its value
    // was last changed by a user edit (as opposed to a change made by a script), its value is not the empty string, and
    // the length of the element's API value is less than the element's minimum allowed value length, then the element
    // is suffering from being too short.
    if wanted & VALIDITY_TOO_SHORT != 0 && !(wanted & VALIDITY_STOP_AT_FIRST != 0 && flags != 0) {
        let minimum_length = non_negative_attribute(element, ak::fly_string_raw!("minlength"));
        if minimum_length >= 0 && length != 0 && length < minimum_length {
            flags |= VALIDITY_TOO_SHORT;
        }
    }
    flags
}

fn part(member: &NodeMember) -> Option<NodeRef> {
    // SAFETY: A textarea element visits the parts of its shadow tree, which keeps them alive.
    unsafe { NodeRef::from_member(member) }
}

fn create_styled_div(main_thread: &mut MainThread<'_>, text_area: NodeRef, style: &str) -> NodeRef {
    let div = element_factory::create_html_element(main_thread, text_area.document(), CreatedElementName::Div);
    set_attribute_value(
        main_thread,
        div,
        ak::fly_string_raw!("style"),
        ak::Utf16String::from_utf8(style),
    );
    div
}

/// Shows the API value of `text_area` in its text node, and shows or hides its placeholder to go with it.
fn show_value(main_thread: &mut MainThread<'_>, text_area: NodeRef) {
    if let Some(text_node) = text_node(&text_area) {
        set_text_node_data(main_thread, text_node, &api_value(text_area));
        update_placeholder_visibility(main_thread, text_area);
    }
}

/// The insertion steps of textarea elements.
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, text_area: NodeRef) {
    create_shadow_tree_if_needed(main_thread, text_area);

    // Whether the placeholder shows is decided by the control's value, which the element keeps in the shadow tree
    // that was just built. The state published as the element connected was read before that existed.
    text_area_step(
        main_thread,
        text_area,
        TextAreaStep::InvalidateStyleAfterPlaceholderShownChange,
    );
}

fn create_shadow_tree_if_needed(main_thread: &mut MainThread<'_>, text_area: NodeRef) {
    if text_area.shadow_root().is_some() {
        return;
    }
    let shadow_root = hooks::create_user_agent_shadow_root(main_thread, text_area, false);

    // NB: unicode-bidi is not inherited, but the paragraphs of the text take the textarea's, which is plaintext with
    //     dir=auto.
    let element = create_styled_div(main_thread, text_area, "display: flex; unicode-bidi: inherit;");
    append(main_thread, shadow_root, element);

    let inner_text = create_styled_div(main_thread, text_area, "width: 100%; unicode-bidi: inherit;");
    text_area_core(&text_area)
        .inner_text_element
        .set(Some(inner_text.pointer()));
    append(main_thread, element, inner_text);

    // NOTE: If `children_changed()` was called before now, the raw value will hold the text content.
    //       Otherwise, it will get filled in whenever that does get called.
    let text = create_text(main_thread, text_area, api_value(text_area));
    set_text_node(text_area, Some(text));
    handle_maxlength_attribute(main_thread, text_area);
    append(main_thread, inner_text, text);

    create_placeholder_element_if_needed(main_thread, text_area);
    update_placeholder_visibility(main_thread, text_area);
}

// OPTIMIZATION: Most textareas have no placeholder attribute, so the element that shows the placeholder and its text
//               node are made only once the attribute is there. They are kept, hidden, when the attribute goes away.
fn create_placeholder_element_if_needed(main_thread: &mut MainThread<'_>, text_area: NodeRef) {
    let core = text_area_core(&text_area);
    if core.placeholder_element.get().is_some() {
        return;
    }
    let Some(inner_text) = part(&core.inner_text_element) else {
        return;
    };
    let element = as_element(main_thread, text_area);
    if !has_attribute(element, ak::fly_string_raw!("placeholder")) {
        return;
    }
    let placeholder = attribute_in_no_namespace(element, ak::fly_string_raw!("placeholder"))
        .map(StringField::to_utf16_string)
        .unwrap_or_default();

    // NB: The placeholder comes right after the editable text.
    let placeholder_element =
        element_factory::create_html_element(main_thread, text_area.document(), CreatedElementName::Div);
    core.placeholder_element.set(Some(placeholder_element.pointer()));
    let parent = inner_text
        .parent()
        .expect("the element that holds the text of a textarea has a parent");
    append(main_thread, parent, placeholder_element);
    hooks::set_associated_shadow_host_pseudo_element(
        main_thread,
        placeholder_element,
        hooks::ShadowHostPseudoElement::Placeholder,
    );

    let placeholder_text_node = create_text(main_thread, text_area, placeholder);
    core.placeholder_text_node.set(Some(placeholder_text_node.pointer()));
    append(main_thread, placeholder_element, placeholder_text_node);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-maxlength
fn handle_maxlength_attribute(main_thread: &mut MainThread<'_>, text_area: NodeRef) {
    if let Some(text_node) = text_node(&text_area) {
        let max_length = non_negative_attribute(as_element(main_thread, text_area), ak::fly_string_raw!("maxlength"));
        text_node.set_text_max_length(main_thread, u32::try_from(max_length).ok());
    }
}

/// Shows the placeholder of `text_area` where it has one and its value is empty, and hides it otherwise.
pub(crate) fn update_placeholder_visibility(main_thread: &mut MainThread<'_>, text_area: NodeRef) {
    let Some(placeholder_element) = part(&text_area_core(&text_area).placeholder_element) else {
        return;
    };
    let Some(text_node) = text_node(&text_area) else {
        return;
    };
    let shows_placeholder = has_attribute(as_element(main_thread, text_area), ak::fly_string_raw!("placeholder"))
        && text_node.read(main_thread).data().units().is_empty();
    let style = if shows_placeholder {
        "display: block; width: 100%; overflow: hidden; margin-inline-start: -100%; pointer-events: none; \
         user-select: none;"
    } else {
        "display: none;"
    };
    // OPTIMIZATION: Most edits leave the placeholder as it was.
    if attribute(
        as_element(main_thread, placeholder_element),
        ak::fly_string_raw!("style"),
    )
    .is_some_and(|current| units_equal_ascii(current.units(), style))
    {
        return;
    }
    set_attribute_value(
        main_thread,
        placeholder_element,
        ak::fly_string_raw!("style"),
        ak::Utf16String::from_utf8(style),
    );
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:children-changed-steps
pub(crate) fn children_changed_steps(
    main_thread: &mut MainThread<'_>,
    text_area: NodeRef,
    _: ChildrenChangeKind,
    _: Option<NodeRef>,
) {
    // The children changed steps for textarea elements must, if the element's dirty value flag is false,
    // set the element's raw value to its child text content.
    if text_control_core(&text_area).has(TEXT_CONTROL_DIRTY_VALUE) {
        return;
    }
    let value = child_text_content(main_thread, text_area);
    set_raw_value(main_thread, text_area, value, CarriageReturns::Possible);
    if let Some(text_node) = text_node(&text_area) {
        set_text_node_data(main_thread, text_node, &api_value(text_area));
    }
    update_placeholder_visibility(main_thread, text_area);
    text_area_step(
        main_thread,
        text_area,
        TextAreaStep::InvalidateStyleAfterPlaceholderShownChange,
    );
}

/// The attribute change steps of textarea elements.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    text_area: NodeRef,
    name: &QualifiedNameImpl,
    _: Option<BorrowedString>,
    value_changed: bool,
) {
    if name.namespace().is_some() {
        return;
    }
    let Utf16StringUnits::Ascii(local_name) = name.local_name().units() else {
        return;
    };
    match local_name {
        b"placeholder" => {
            if let Some(placeholder_text_node) = part(&text_area_core(&text_area).placeholder_text_node) {
                let placeholder =
                    attribute_in_no_namespace(as_element(main_thread, text_area), ak::fly_string_raw!("placeholder"))
                        .map(StringField::to_utf16_string)
                        .unwrap_or_default();
                set_text_node_data(main_thread, placeholder_text_node, &placeholder);
            } else {
                create_placeholder_element_if_needed(main_thread, text_area);
            }
            update_placeholder_visibility(main_thread, text_area);
        }
        b"maxlength" => handle_maxlength_attribute(main_thread, text_area),
        // rows and cols feed the element's default preferred size, which reaches layout
        // only through the replaced-content facts; nothing else schedules a relayout.
        b"rows" | b"cols" if value_changed => {
            set_needs_layout_update(
                main_thread,
                text_area,
                LayoutUpdateReason::DefaultPreferredSizeAttributeChange,
            );
        }
        _ => {}
    }

    // AD-HOC: A change to any of these attributes can change whether the element satisfies its constraints, and
    //         therefore which validity pseudo-classes match.
    if matches!(local_name, b"required" | b"maxlength" | b"minlength") {
        hooks::invalidate_style_after_validity_change(main_thread, text_area);
    }
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#limited-to-only-positive-numbers-with-fallback
fn positive_attribute_with_fallback(
    main_thread: &MainThread<'_>,
    text_area: NodeRef,
    name: usize,
    default: u32,
) -> u32 {
    u32::try_from(non_negative_attribute(as_element(main_thread, text_area), name))
        .ok()
        .filter(|&value| value > 0)
        .unwrap_or(default)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-cols
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_text_area_cols(text_area: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, text_area) = unsafe { main_thread_and_node(text_area) };
    // The cols and rows attributes are limited to only positive numbers with fallback. The cols IDL attribute's default
    // value is 20.
    positive_attribute_with_fallback(&main_thread, text_area, ak::fly_string_raw!("cols"), 20)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-rows
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_text_area_rows(text_area: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, text_area) = unsafe { main_thread_and_node(text_area) };
    // The cols and rows attributes are limited to only positive numbers with fallback. The rows IDL attribute's default
    // value is 2.
    positive_attribute_with_fallback(&main_thread, text_area, ak::fly_string_raw!("rows"), 2)
}
