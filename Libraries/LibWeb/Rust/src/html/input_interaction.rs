/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the user does to an input element beyond editing its text: committing a change, the Enter key, the spin
//! buttons and arrow keys that step its value, dragging the thumb of a slider, and the cancel button of a search field.
//!
//! Firing the events and working out where on a slider the pointer is stay in C++, which the steps here reach through
//! hooks::input_step().

use crate::dom::element_core::INPUT_TYPE_STATE_CHECKBOX;
use crate::dom::element_core::INPUT_TYPE_STATE_COLOR;
use crate::dom::element_core::INPUT_TYPE_STATE_EMAIL;
use crate::dom::element_core::INPUT_TYPE_STATE_FILE_UPLOAD;
use crate::dom::element_core::INPUT_TYPE_STATE_NUMBER;
use crate::dom::element_core::INPUT_TYPE_STATE_PASSWORD;
use crate::dom::element_core::INPUT_TYPE_STATE_RADIO_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_RANGE;
use crate::dom::element_core::INPUT_TYPE_STATE_SEARCH;
use crate::dom::element_core::INPUT_TYPE_STATE_TELEPHONE;
use crate::dom::element_core::INPUT_TYPE_STATE_TEXT;
use crate::dom::element_core::INPUT_TYPE_STATE_URL;
use crate::dom::hooks;
use crate::dom::hooks::InputStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::form::blocks_implicit_submission;
use crate::html::form::implicitly_submit_form;
use crate::html::form_owner::default_button;
use crate::html::form_owner::form_owner;
use crate::html::input::allowed_value_step;
use crate::html::input::convert_number_to_string;
use crate::html::input::maximum;
use crate::html::input::minimum;
use crate::html::input::step_up_or_down;
use crate::html::input_state;
use crate::html::input_state::type_state;
use crate::html::text_control::INPUT_HAS_UNCOMMITTED_CHANGES;
use crate::html::text_control::set_user_validity;
use crate::html::text_control::text_control_core;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

fn is_mutable(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    input_state::is_mutable(main_thread, input, input_state::facts(type_state(input)))
}

fn has_uncommitted_changes(input: NodeRef) -> bool {
    text_control_core(&input).has(INPUT_HAS_UNCOMMITTED_CHANGES)
}

fn set_has_uncommitted_changes(input: NodeRef, value: bool) {
    text_control_core(&input).set(INPUT_HAS_UNCOMMITTED_CHANGES, value);
}

/// Fires the change event at `input`, an input element, for the change of its value or checkedness that the user made,
/// where there is one that is not committed yet, or where the change event fires on each commit for its state.
pub(crate) fn commit_pending_changes(main_thread: &mut MainThread<'_>, input: NodeRef) {
    // The change event fires when the value is committed, if that makes sense for the control,
    // or else when the control loses focus
    if matches!(
        type_state(input),
        INPUT_TYPE_STATE_EMAIL
            | INPUT_TYPE_STATE_NUMBER
            | INPUT_TYPE_STATE_PASSWORD
            | INPUT_TYPE_STATE_SEARCH
            | INPUT_TYPE_STATE_TELEPHONE
            | INPUT_TYPE_STATE_TEXT
            | INPUT_TYPE_STATE_URL
            | INPUT_TYPE_STATE_CHECKBOX
            | INPUT_TYPE_STATE_RADIO_BUTTON
            | INPUT_TYPE_STATE_RANGE
            | INPUT_TYPE_STATE_COLOR
            | INPUT_TYPE_STATE_FILE_UPLOAD
    ) && !has_uncommitted_changes(input)
    {
        return;
    }

    set_has_uncommitted_changes(input, false);

    hooks::input_step(main_thread, input, InputStep::FireChangeEvent, false);
}

/// Clears the value of `input`, an input element, for a click on the cancel button of a search field.
fn clear_search_value(main_thread: &mut MainThread<'_>, input: NodeRef) {
    if type_state(input) != INPUT_TYPE_STATE_SEARCH
        || !is_mutable(main_thread, input)
        || text_control_core(&input).value().is_empty()
    {
        return;
    }
    let set = input_state::set_value(main_thread, input, ak::Utf16String::default());
    assert!(set.is_ok(), "only setting the value of a file input can throw");
    set_has_uncommitted_changes(input, true);
    hooks::input_step(main_thread, input, InputStep::FireInputEvent, false);
}

/// Clears the search field whose shadow tree holds `button`, where `button` is the cancel button of a search field,
/// and answers whether it is one.
pub(crate) fn clear_search_input_of_cancel_button(main_thread: &mut MainThread<'_>, button: NodeRef) -> bool {
    if !hooks::is_search_cancel_button(main_thread, button) {
        return false;
    }
    let root = button.root();
    if root.is_shadow_root()
        && let Some(input) = root.host()
    {
        assert!(input.class_id() == NodeClassId::HTMLInputElement);
        clear_search_value(main_thread, input);
    }
    true
}

/// What the Enter key does in `input`, an input element.
fn handle_return_key(main_thread: &mut MainThread<'_>, input: NodeRef) {
    // NB: Without a default button, only a field that blocks implicit submission submits its form on Enter.
    if let Some(form) = form_owner(input)
        && (default_button(form).is_some() || blocks_implicit_submission(type_state(input)))
    {
        implicitly_submit_form(main_thread, form);
    } else if has_uncommitted_changes(input) {
        commit_pending_changes(main_thread, input);
    }
}

// AD-HOC: Steps the value of the element for the user's interaction with its spin buttons or arrow keys, and fires the
//         events that such a change of the value fires.
fn step_for_user_interaction(main_thread: &mut MainThread<'_>, input: NodeRef, is_down: bool, commit_change: bool) {
    if type_state(input) != INPUT_TYPE_STATE_NUMBER
        || !is_mutable(main_thread, input)
        || allowed_value_step(main_thread, input).is_none()
    {
        return;
    }

    if !matches!(step_up_or_down(main_thread, input, is_down, 1, true), Ok(true)) {
        return;
    }

    set_has_uncommitted_changes(input, true);
    // NB: The flag says that the user typed the value as text.
    hooks::input_step(main_thread, input, InputStep::UserInteractionDidChangeValue, true);
    if commit_change {
        commit_pending_changes(main_thread, input);
    }
}

fn commit_slider_change(main_thread: &mut MainThread<'_>, input: NodeRef) {
    if type_state(input) != INPUT_TYPE_STATE_RANGE || !has_uncommitted_changes(input) {
        return;
    }
    set_user_validity(main_thread, input, true);
    commit_pending_changes(main_thread, input);
}

fn slider_value_did_change(main_thread: &mut MainThread<'_>, input: NodeRef, commit: bool) {
    hooks::input_step(main_thread, input, InputStep::UserInteractionDidChangeValue, false);
    if commit {
        commit_slider_change(main_thread, input);
    }
}

/// Sets the value of `input`, an input element in the Range state, to `number`, as the user does by moving its thumb,
/// and commits the change where `commit` says so.
fn set_slider_value_from_user(main_thread: &mut MainThread<'_>, input: NodeRef, number: f64, commit: bool) {
    if type_state(input) != INPUT_TYPE_STATE_RANGE || !is_mutable(main_thread, input) || !number.is_finite() {
        return;
    }
    let previous_value = input_state::value(main_thread, input);
    let value = convert_number_to_string(type_state(input), number);
    let set = input_state::set_value(main_thread, input, ak::Utf16String::from_ascii(value.as_bytes()));
    assert!(set.is_ok(), "only setting the value of a file input can throw");
    if input_state::value(main_thread, input) != previous_value {
        slider_value_did_change(main_thread, input, commit);
    }
}

/// Steps the value of `input`, an input element in the Range state, for a press of an arrow or page key, down where
/// `is_down` and up otherwise, `n` times, and answers whether the key steps it.
fn step_for_range_key(main_thread: &mut MainThread<'_>, input: NodeRef, is_down: bool, n: i32) -> bool {
    if type_state(input) != INPUT_TYPE_STATE_RANGE
        || !is_mutable(main_thread, input)
        || allowed_value_step(main_thread, input).is_none()
    {
        return false;
    }

    let value_before_key = input_state::value(main_thread, input);
    let stepped = step_up_or_down(main_thread, input, is_down, n, false);
    assert!(stepped.is_ok(), "stepping a range input cannot throw");

    if input_state::value(main_thread, input) != value_before_key {
        slider_value_did_change(main_thread, input, true);
    }
    true
}

/// Commits the change of the value of `input`, an input element, that the user made by dragging its thumb, where
/// the value differs from `value_before_edit`, the value before the drag.
fn finish_slider_drag(main_thread: &mut MainThread<'_>, input: NodeRef, value_before_edit: &ak::Utf16String) {
    if input_state::value(main_thread, input) == *value_before_edit {
        set_has_uncommitted_changes(input, false);
    }
    commit_slider_change(main_thread, input);
}

/// Fires the change event at `input`, an input element, where the user made a change of its value that it did not
/// commit before it lost the focus.
fn did_lose_focus(main_thread: &mut MainThread<'_>, input: NodeRef) {
    // NB: Removal discards pending changes, as does switching to a type to which change does not apply.
    if !input.is_connected()
        || input_state::facts(type_state(input)) & input_state::INPUT_FACT_CHANGE_EVENT_APPLIES == 0
    {
        set_has_uncommitted_changes(input, false);
        return;
    }
    if has_uncommitted_changes(input) {
        commit_pending_changes(main_thread, input);
    }
}

/// Step 2.1 of the focus update steps for `input`, an input element that loses the focus.
/// https://html.spec.whatwg.org/multipage/interaction.html#focus-update-steps
pub(crate) fn focus_update_steps_commit_changes(main_thread: &mut MainThread<'_>, input: NodeRef) {
    let facts = input_state::facts(type_state(input));
    if facts & input_state::INPUT_FACT_CHANGE_EVENT_APPLIES != 0
        && facts & input_state::INPUT_FACT_HAS_INPUT_ACTIVATION_BEHAVIOR == 0
        && has_uncommitted_changes(input)
    {
        // 1. Set entry's user validity to true.
        set_user_validity(main_thread, input, true);

        // 2. Fire an event named change at the element, with the bubbles attribute initialized to true.
        commit_pending_changes(main_thread, input);
    }
}

/// See [`commit_pending_changes`], for C++.
///
/// # Safety
///
/// The element must be a live input element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_commit_pending_changes(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    commit_pending_changes(&mut main_thread, input);
}

/// See [`did_lose_focus`], for C++.
///
/// # Safety
///
/// The element must be a live input element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_commit_changes_that_lost_focus(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    did_lose_focus(&mut main_thread, input);
}

/// See [`handle_return_key`], for C++.
///
/// # Safety
///
/// The element must be a live input element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_handle_return_key(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    handle_return_key(&mut main_thread, input);
}

/// See [`step_for_user_interaction`], for C++.
///
/// # Safety
///
/// The element must be a live input element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_step_for_user_interaction(
    input: &NodeCell,
    is_down: bool,
    commit_change: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    step_for_user_interaction(&mut main_thread, input, is_down, commit_change);
}

/// See [`step_for_range_key`], for C++.
///
/// # Safety
///
/// The element must be a live input element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_step_for_range_key(input: &NodeCell, is_down: bool, n: i32) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    step_for_range_key(&mut main_thread, input, is_down, n)
}

/// See [`set_slider_value_from_user`], for C++.
///
/// # Safety
///
/// The element must be a live input element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_set_slider_value_from_user(input: &NodeCell, number: f64, commit: bool) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    set_slider_value_from_user(&mut main_thread, input, number, commit);
}

/// Sets the value of `input`, an input element in the Range state, to the one at `fraction` of the way from its minimum
/// to its maximum, as the user does by dragging its thumb there, without committing the change, for C++.
///
/// # Safety
///
/// The element must be a live input element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_set_slider_value_from_fraction(input: &NodeCell, fraction: f64) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    let (Some(minimum), Some(maximum)) = (minimum(&main_thread, input), maximum(&main_thread, input)) else {
        return;
    };
    if minimum > maximum {
        return;
    }
    // NB: Weight the bounds rather than scale maximum - minimum, which overflows for bounds near the double limits.
    set_slider_value_from_user(
        &mut main_thread,
        input,
        minimum * (1.0 - fraction) + maximum * fraction,
        false,
    );
}

/// See [`finish_slider_drag`], with the value before the drag the string whose raw word is `value_before_edit`, which
/// C++ lends for the call, for C++.
///
/// # Safety
///
/// The element must be a live input element, the word that of a live string, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_finish_slider_drag(input: &NodeCell, value_before_edit: usize) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    // SAFETY: Guaranteed by the caller.
    let value_before_edit = unsafe { ak::Utf16String::from_raw_borrowed(value_before_edit) };
    finish_slider_drag(&mut main_thread, input, &value_before_edit);
}
