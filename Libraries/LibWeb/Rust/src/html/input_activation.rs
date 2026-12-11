/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The activation behavior of the input element, and its input activation behavior in each type attribute state.
//! https://html.spec.whatwg.org/multipage/input.html#the-input-element:activation-behaviour
//!
//! The legacy-pre-activation and legacy-canceled-activation behaviors are in radio_button_group.rs. Firing events and
//! showing pickers stay in C++, which the steps here reach through hooks::input_step().

use crate::dom::dispatch::{CHANGE, EVENT_INIT_BUBBLES, EVENT_INIT_COMPOSED, INPUT, fire_an_event};
use crate::dom::element_core::INPUT_TYPE_STATE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_CHECKBOX;
use crate::dom::element_core::INPUT_TYPE_STATE_COLOR;
use crate::dom::element_core::INPUT_TYPE_STATE_FILE_UPLOAD;
use crate::dom::element_core::INPUT_TYPE_STATE_IMAGE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_RADIO_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_RESET_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_SUBMIT_BUTTON;
use crate::dom::event::EventRef;
use crate::dom::hooks;
use crate::dom::hooks::InputStep;
use crate::dom::node_ref::NodeRef;
use crate::html::button::popover_target_attribute_activation_behavior;
use crate::html::button::popover_target_element;
use crate::html::form::reset_form;
use crate::html::form::submit_form;
use crate::html::form::user_navigation_involvement;
use crate::html::form_controls::is_disabled_form_control;
use crate::html::form_owner::form_owner;
use crate::html::input_extras::ensure_input_extras;
use crate::html::input_state::facts;
use crate::html::input_state::is_mutable;
use crate::html::input_state::type_state;
use crate::html::radio_button_group::forget_legacy_pre_activation_state;
use crate::html::text_control::INPUT_CHECKED_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR;
use crate::html::text_control::set_user_validity;
use crate::html::text_control::text_control_core;
use crate::stage::MainThread;

/// Whether `input`, an input element, has activation behavior.
pub(crate) fn has_activation_behavior(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    // https://html.spec.whatwg.org/multipage/input.html#the-input-element:activation-behaviour
    // Input activation runs this element's input activation behavior, if any,
    // and then popover target activation.
    // https://html.spec.whatwg.org/multipage/input.html#button-state-(type=button)
    // Button-state inputs have no input activation behavior.
    //
    // NB: Per spec, input elements have activation behavior even when those
    //     steps are a no-op. However, making a no-op input button the
    //     activation target prevents activation behavior on ancestor anchors.
    //     For compatibility with other browsers, let plain input buttons yield
    //     to ancestors.
    !(type_state(input) == INPUT_TYPE_STATE_BUTTON && popover_target_element(main_thread, input).is_none())
}

/// The activation behavior of input elements, after which what the legacy-pre-activation behavior saved is forgotten,
/// as its legacy-canceled-activation behavior does not run.
pub(crate) fn activation_behavior(main_thread: &mut MainThread<'_>, input: NodeRef, event: EventRef, _: bool) {
    run_activation_behavior(main_thread, input, event);
    forget_legacy_pre_activation_state(input);
}

/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:activation-behaviour
fn run_activation_behavior(main_thread: &mut MainThread<'_>, input: NodeRef, event: EventRef) {
    // The activation behavior for input elements are these steps:

    // 1. If element is not mutable, and element's type attribute is neither in the Checkbox nor in the Radio state, then
    //    return.
    let state = type_state(input);
    if !is_mutable(main_thread, input, facts(state))
        && state != INPUT_TYPE_STATE_CHECKBOX
        && state != INPUT_TYPE_STATE_RADIO_BUTTON
    {
        return;
    }

    // 2. Run element's input activation behavior, if any, and do nothing otherwise.
    run_input_activation_behavior(main_thread, input, event);

    // 3. If element has a form owner and element's type attribute is not in the Button state, then return.
    if form_owner(input).is_some() && type_state(input) != INPUT_TYPE_STATE_BUTTON {
        return;
    }

    // 4. Run the popover target attribute activation behavior given element and event's target.
    if let Some(target) = event.target_node() {
        popover_target_attribute_activation_behavior(main_thread, input, target);
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#input-activation-behavior
fn run_input_activation_behavior(main_thread: &mut MainThread<'_>, input: NodeRef, event: EventRef) {
    match type_state(input) {
        INPUT_TYPE_STATE_CHECKBOX | INPUT_TYPE_STATE_RADIO_BUTTON => {
            // 1. If the element is not connected, then return.
            if !input.is_connected() {
                return;
            }

            // INTEROP: Browsers do not fire input and change events at a radio button that was already checked before
            //          it was activated.
            if type_state(input) == INPUT_TYPE_STATE_RADIO_BUTTON
                && text_control_core(&input).has(INPUT_CHECKED_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR)
            {
                return;
            }

            // INTEROP: The spec doesn't set user validity here, but other engines count a user's click on a checkbox or
            //          radio button as interaction with it.
            if event.is_trusted() {
                set_user_validity(main_thread, input, true);
            }

            // 2. Fire an event named input at the element with the bubbles and composed attributes initialized to true.
            fire_an_event(main_thread, input, INPUT, EVENT_INIT_BUBBLES | EVENT_INIT_COMPOSED);

            // 3. Fire an event named change at the element with the bubbles attribute initialized to true.
            fire_an_event(main_thread, input, CHANGE, EVENT_INIT_BUBBLES);
        }
        // https://html.spec.whatwg.org/multipage/input.html#submit-button-state-(type=submit)
        INPUT_TYPE_STATE_SUBMIT_BUTTON => {
            // The input element represents a button that, when activated, submits the form.
            if is_disabled_form_control(main_thread, input) {
                return;
            }

            // 1. If the element does not have a form owner, then return.
            let Some(form) = form_owner(input) else {
                return;
            };

            // 2. If the element's node document is not fully active, then return.
            if !hooks::is_fully_active(main_thread, input.document()) {
                return;
            }

            // 3. Submit the element's form owner from the element with userInvolvement set to event's user navigation
            //    involvement.
            submit_form(main_thread, form, input, false, user_navigation_involvement(event));
        }
        INPUT_TYPE_STATE_FILE_UPLOAD | INPUT_TYPE_STATE_COLOR => {
            hooks::input_step(main_thread, input, InputStep::ShowThePickerIfApplicable, false);
        }
        // https://html.spec.whatwg.org/multipage/input.html#image-button-state-(type=image):input-activation-behavior
        INPUT_TYPE_STATE_IMAGE_BUTTON => {
            // 1. If the element does not have a form owner, then return.
            let Some(form) = form_owner(input) else {
                return;
            };

            // 2. If the element's node document is not fully active, then return.
            if !hooks::is_fully_active(main_thread, input.document()) {
                return;
            }

            // 3. If the user activated the control while explicitly selecting a coordinate, then set the element's
            //    selected coordinate to that coordinate.
            if event.is_trusted() {
                let facts = hooks::hyperlink_activation_facts(main_thread, input, event);
                if facts.is_mouse_event {
                    // NB: The offsets are CSS pixels in fixed point, which are truncated to integers.
                    let coordinate = (facts.offset_x / 64, facts.offset_y / 64);
                    ensure_input_extras(main_thread, input)
                        .selected_coordinate
                        .set(coordinate);
                }
            }

            // 4. Submit the element's form owner from the element with userInvolvement set to event's user navigation
            //    involvement.
            submit_form(main_thread, form, input, false, user_navigation_involvement(event));
        }
        // https://html.spec.whatwg.org/multipage/input.html#reset-button-state-(type=reset)
        INPUT_TYPE_STATE_RESET_BUTTON => {
            // The input element represents a button that, when activated, resets the form.
            if is_disabled_form_control(main_thread, input) {
                return;
            }

            // 1. If the element does not have a form owner, then return.
            let Some(form) = form_owner(input) else {
                return;
            };

            // 2. If the element's node document is not fully active, then return.
            if !hooks::is_fully_active(main_thread, input.document()) {
                return;
            }

            // 3. Reset the form owner from the element.
            reset_form(main_thread, form);
        }
        _ => {}
    }
}
