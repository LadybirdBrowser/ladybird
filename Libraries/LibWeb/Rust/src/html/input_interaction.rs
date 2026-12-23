/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the user does to an input element beyond editing its text: committing a change, the Enter key, the spin
//! buttons and arrow keys that step its value, dragging the thumb of a slider, the cancel button of a search field, and
//! the color the user picks.

use core::ptr::NonNull;

use crate::css::css_enums::direction;
use crate::css::css_enums::writing_mode;
use crate::css::css_pixels::CssPixelPoint;
use crate::css::css_pixels::CssPixels;
use crate::dom::bindings;
use crate::dom::bindings::OnMainThread;
use crate::dom::cssom_view::MouseEventGeometry;
use crate::dom::cssom_view::document_and_host;
use crate::dom::cssom_view::forced_read;
use crate::dom::cssom_view::layout_node;
use crate::dom::dispatch::{CHANGE, EVENT_INIT_BUBBLES, EVENT_INIT_COMPOSED, INPUT, fire_an_event, fire_input_event};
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
use crate::dom::hooks::GeometryRead;
use crate::dom::hooks::InputStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::editing::history::forget_steps_for;
use crate::html::form::blocks_implicit_submission;
use crate::html::form::implicitly_submit_form;
use crate::html::form_owner::default_button;
use crate::html::form_owner::form_owner;
use crate::html::input::allowed_value_step;
use crate::html::input::convert_number_to_string;
use crate::html::input::maximum;
use crate::html::input::minimum;
use crate::html::input::step_up_or_down;
use crate::html::input_shadow_tree;
use crate::html::input_state;
use crate::html::input_state::type_state;
use crate::html::text_control::INPUT_HAS_UNCOMMITTED_CHANGES;
use crate::html::text_control::SELECTION_DIRECTION_NONE;
use crate::html::text_control::SelectionSource;
use crate::html::text_control::TEXT_CONTROL_DIRTY_VALUE;
use crate::html::text_control::TEXT_CONTROL_USER_VALIDITY;
use crate::html::text_control::TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT;
use crate::html::text_control::set_the_selection_range;
use crate::html::text_control::set_user_validity;
use crate::html::text_control::text_control_core;
use crate::painting::paint_read::GeometryRead as _;
use crate::painting::paint_read::PaintRead;
use crate::painting::paintable_geometry;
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

/// The raw word of the interned string "insertText".
const INSERT_TEXT: usize = ak::fly_string_raw!("insertText");

/// How the user changed the value of an input element, see [`user_interaction_did_change_input_value`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UserInputValue {
    /// The user typed the value as text, so the input event has the insertText input type and the value as its data.
    Typed,
    NotTyped,
}

/// Fires the input event of a change of the value of `input`, an input element, that the user made, as `how` says.
/// The event is dispatched synchronously, so this runs script, which can change the value and the checkedness of
/// `input` again.
///
/// Can run script, allocate and change the tree.
pub(crate) fn user_interaction_did_change_input_value(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    how: UserInputValue,
) {
    if type_state(input) == INPUT_TYPE_STATE_RANGE {
        set_has_uncommitted_changes(input, true);
    }

    // https://html.spec.whatwg.org/multipage/input.html#common-input-element-events
    // INTEROP: HTML queues this event, but other browsers dispatch it synchronously. Controlled form controls rely on
    //          observing each edit before rendering can restore an older value.
    match how {
        UserInputValue::Typed => {
            let value = input_state::value(main_thread, input);
            fire_input_event(main_thread, input, INSERT_TEXT, Some(&value));
        }
        UserInputValue::NotTyped => {
            let empty = ak::utf16_short_string_raw("").expect("the empty string is a short string");
            fire_input_event(main_thread, input, empty, None);
        }
    }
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

    fire_an_event(main_thread, input, CHANGE, EVENT_INIT_BUBBLES);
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
    fire_an_event(main_thread, input, INPUT, EVENT_INIT_BUBBLES | EVENT_INIT_COMPOSED);
}

/// Clears the search field whose shadow tree holds `button`, where `button` is the cancel button of a search field,
/// and answers whether it is one.
pub(crate) fn clear_search_input_of_cancel_button(main_thread: &mut MainThread<'_>, button: NodeRef) -> bool {
    let root = button.root();
    let Some(input) = root.is_shadow_root().then(|| root.host()).flatten() else {
        return false;
    };
    if input.class_id() != NodeClassId::HTMLInputElement || !input_shadow_tree::is_search_clear_button(input, button) {
        return false;
    }
    clear_search_value(main_thread, input);
    true
}

/// What the Enter key does in `input`, an input element.
pub(crate) fn handle_return_key(main_thread: &mut MainThread<'_>, input: NodeRef) {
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
pub(crate) fn step_for_user_interaction(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    is_down: bool,
    commit_change: bool,
) {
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
    user_interaction_did_change_input_value(main_thread, input, UserInputValue::Typed);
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
    user_interaction_did_change_input_value(main_thread, input, UserInputValue::NotTyped);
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
pub(crate) fn step_for_range_key(main_thread: &mut MainThread<'_>, input: NodeRef, is_down: bool, n: i32) -> bool {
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

/// How far `viewport_position` is along `track`, the track of a slider whose thumb is `thumb`, from the position of the
/// thumb at the minimum to that at the maximum, or none if the thumb cannot travel.
fn slider_fraction_at_position(
    main_thread: &mut MainThread<'_>,
    track: NodeRef,
    thumb: NodeRef,
    viewport_position: CssPixelPoint,
) -> Option<f64> {
    let facts = hooks::prepare_geometry_read(main_thread, track, GeometryRead::OffsetLeft);
    let geometry = MouseEventGeometry::of_document(main_thread, track.document(), &facts);
    let host = document_and_host(main_thread, track.document())?;
    let track = layout_node(main_thread, host, track)?;
    let thumb = layout_node(main_thread, host, thumb);
    let offset = geometry.offset_in_box(track, viewport_position)?;
    host.read_rows(forced_read(), false, |rows| {
        let style = rows.node_style_if_live(track)?;
        let writing_mode = style.writing_mode();
        let is_horizontal = writing_mode == writing_mode::HORIZONTAL_TB;
        let content_size = paintable_geometry::unbroken_content_size(rows, track);
        let track_length = if is_horizontal {
            content_size.width
        } else {
            content_size.height
        };
        let thumb_length =
            thumb
                .filter(|&thumb| rows.paintable_row_is_populated(thumb))
                .map_or(CssPixels::default(), |thumb| {
                    let thumb_rect = paintable_geometry::absolute_border_box_rect(rows, thumb);
                    if is_horizontal {
                        thumb_rect.width
                    } else {
                        thumb_rect.height
                    }
                });
        let travel = track_length - thumb_length;
        if travel <= CssPixels::default() {
            return None;
        }
        let pointer = if is_horizontal { offset.x } else { offset.y }.to_double();
        let fraction = ((pointer - thumb_length.to_double() / 2.0) / travel.to_double()).clamp(0.0, 1.0);
        let is_reversed = (style.direction() == direction::RTL) != (writing_mode == writing_mode::SIDEWAYS_LR);
        Some(if is_reversed { 1.0 - fraction } else { fraction })
    })
}

/// Sets the value of `input`, an input element, to the one at `viewport_position` of its slider, as the user does by
/// dragging its thumb there, without committing the change.
fn set_slider_value_from_position(main_thread: &mut MainThread<'_>, input: NodeRef, viewport_position: CssPixelPoint) {
    if type_state(input) != INPUT_TYPE_STATE_RANGE {
        return;
    }
    let Some((track, thumb)) = input_shadow_tree::slider_track_and_thumb(input) else {
        return;
    };
    let Some(fraction) = slider_fraction_at_position(main_thread, track, thumb, viewport_position) else {
        return;
    };
    let (Some(minimum), Some(maximum)) = (minimum(main_thread, input), maximum(main_thread, input)) else {
        return;
    };
    if minimum > maximum {
        return;
    }
    // NB: Weight the bounds rather than scale maximum - minimum, which overflows for bounds near the double limits.
    set_slider_value_from_user(
        main_thread,
        input,
        minimum * (1.0 - fraction) + maximum * fraction,
        false,
    );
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

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_did_choose_data_list_suggestion(
    input: &NodeCell,
    caret: u32,
    value_changed: bool,
) {
    let (mut main_thread, input) = unsafe { main_thread_and_node(input) };
    if value_changed {
        forget_steps_for(&mut main_thread, input);
    }
    set_the_selection_range(
        &mut main_thread,
        input,
        Some(caret),
        Some(caret),
        SELECTION_DIRECTION_NONE,
        SelectionSource::Ui,
    );
    text_control_core(&input).set(TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT, true);
    set_has_uncommitted_changes(input, true);
    set_user_validity(&mut main_thread, input, true);
}

/// See [`commit_pending_changes`], for C++.
///
/// # Safety
///
/// The element must be a live input element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_commit_pending_changes(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { main_thread_and_node(input) };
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
    let (mut main_thread, input) = unsafe { main_thread_and_node(input) };
    did_lose_focus(&mut main_thread, input);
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
    let (mut main_thread, input) = unsafe { main_thread_and_node(input) };
    step_for_user_interaction(&mut main_thread, input, is_down, commit_change);
}

/// See [`set_slider_value_from_user`], for C++.
///
/// # Safety
///
/// The element must be a live input element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_set_slider_value_from_user(input: &NodeCell, number: f64, commit: bool) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { main_thread_and_node(input) };
    set_slider_value_from_user(&mut main_thread, input, number, commit);
}

/// The input element that a press on `pressed_node` starts to drag the thumb of, if any.
pub fn slider_dragged_by_press(cx: impl OnMainThread, pressed_node: &NodeCell) -> Option<NonNull<NodeCell>> {
    let (main_thread, pressed_node) = bindings::main_thread_and_node(cx, pressed_node);
    core::iter::successors(Some(pressed_node), |node| node.parent_or_shadow_host())
        .find(|node| node.class_id() == NodeClassId::HTMLInputElement)
        .filter(|&input| type_state(input) == INPUT_TYPE_STATE_RANGE && is_mutable(&main_thread, input))
        .map(|input| NonNull::from(input.cell()))
}

/// Whether the user may go on dragging the thumb of `input`, an input element.
pub fn may_drag_slider(cx: impl OnMainThread, input: &NodeCell) -> bool {
    let (mut main_thread, input) = bindings::main_thread_and_node(cx, input);
    input.is_connected()
        && hooks::is_fully_active(&mut main_thread, input.document())
        && is_mutable(&main_thread, input)
        && type_state(input) == INPUT_TYPE_STATE_RANGE
}

/// The value of `input`, an input element, if every change that the user made of it is committed.
pub fn committed_slider_value(cx: impl OnMainThread, input: &NodeCell) -> Option<ak::Utf16String> {
    let (mut main_thread, input) = bindings::main_thread_and_node(cx, input);
    (!has_uncommitted_changes(input)).then(|| input_state::value(&mut main_thread, input))
}

/// The value of `input`, an input element.
pub fn slider_value(cx: impl OnMainThread, input: &NodeCell) -> ak::Utf16String {
    let (mut main_thread, input) = bindings::main_thread_and_node(cx, input);
    input_state::value(&mut main_thread, input)
}

/// See [`set_slider_value_from_position`].
pub fn drag_slider_to(cx: impl OnMainThread, input: &NodeCell, viewport_position: CssPixelPoint) {
    let (mut main_thread, input) = bindings::main_thread_and_node(cx, input);
    set_slider_value_from_position(&mut main_thread, input, viewport_position);
}

/// See [`finish_slider_drag`].
pub fn end_slider_drag(cx: impl OnMainThread, input: &NodeCell, value_before_edit: &ak::Utf16String) {
    let (mut main_thread, input) = bindings::main_thread_and_node(cx, input);
    finish_slider_drag(&mut main_thread, input, value_before_edit);
}

/// What the user picking `picked_value`, the serialization of a color without its alpha, in the color picker of
/// `input`, a color input element, does, where `closed` says that the user closed the picker with it.
fn did_pick_color(main_thread: &mut MainThread<'_>, input: NodeRef, picked_value: ak::Utf16String, closed: bool) {
    // then when the user changes the element's value
    // NB: The value sanitization algorithm reads the dirty value flag, so the flag is set first.
    text_control_core(&input).set(TEXT_CONTROL_DIRTY_VALUE, true);
    let value = input_state::sanitize_value(main_thread, input, picked_value);
    drop(text_control_core(&input).replace_value(value));

    // NB: The color well shows the value.
    input_shadow_tree::update_shadow_tree(main_thread, input);

    // the user agent must queue an element task on the user interaction task source
    user_interaction_did_change_input_value(main_thread, input, UserInputValue::NotTyped);

    if !closed {
        return;
    }
    hooks::input_step(main_thread, input, InputStep::ClosePicker, false);

    // https://html.spec.whatwg.org/multipage/input.html#common-input-element-events
    // [...] any time the user commits the change, the user agent must queue an element task on the user interaction task source given the input element to
    // https://github.com/whatwg/html/issues/1080
    // INTEROP: Other engines synchronously notify script when the user commits the change.

    // set its user validity to true
    text_control_core(&input).set(TEXT_CONTROL_USER_VALIDITY, true);

    // AD-HOC: Setting the user validity changes which of the :user-valid and :user-invalid pseudo-classes match.
    hooks::invalidate_style_after_validity_change(main_thread, input);

    // and fire an event named change at the input element, with the bubbles attribute initialized to true.
    fire_an_event(main_thread, input, CHANGE, EVENT_INIT_BUBBLES);
}

/// What the user dismissing the color picker of `input`, a color input element whose value was `value_before_picker`
/// as the picker opened, does.
fn did_dismiss_color_picker(main_thread: &mut MainThread<'_>, input: NodeRef, value_before_picker: ak::Utf16String) {
    // NB: The alpha or colorspace attribute can have changed since the picker opened.
    let restored_value = input_state::sanitize_value(main_thread, input, value_before_picker);
    let core = text_control_core(&input);
    if core.value == restored_value {
        return;
    }
    drop(core.replace_value(restored_value));
    input_shadow_tree::update_shadow_tree(main_thread, input);
    user_interaction_did_change_input_value(main_thread, input, UserInputValue::NotTyped);
}

/// See [`did_pick_color`], with the picked value the string whose raw word is `picked_value`, whose reference passes to
/// Rust, for C++.
///
/// # Safety
///
/// The element must be a live color input element, the word that of a live string, and the call must be made on the
/// main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_did_pick_color(input: &NodeCell, picked_value: usize, closed: bool) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { main_thread_and_node(input) };
    // SAFETY: Guaranteed by the caller.
    let picked_value = unsafe { ak::Utf16String::from_raw_owned(picked_value) };
    did_pick_color(&mut main_thread, input, picked_value, closed);
}

/// See [`did_dismiss_color_picker`], with the value before the picker the string whose raw word is
/// `value_before_picker`, whose reference passes to Rust, for C++.
///
/// # Safety
///
/// The element must be a live color input element, the word that of a live string, and the call must be made on the
/// main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_did_dismiss_color_picker(input: &NodeCell, value_before_picker: usize) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { main_thread_and_node(input) };
    // SAFETY: Guaranteed by the caller.
    let value_before_picker = unsafe { ak::Utf16String::from_raw_owned(value_before_picker) };
    did_dismiss_color_picker(&mut main_thread, input, value_before_picker);
}
