/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The constraint validation of submittable elements,
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constraints
//!
//! An element keeps its custom validity error message, and a form-associated custom element its validity flags, its
//! validation message and its validation anchor, in its rarer extras.

use crate::css::state_invalidation::invalidate_after_validity_change;
use crate::dom::bindings;
use crate::dom::dispatch::{EVENT_INIT_CANCELABLE, INVALID, fire_an_event};
use crate::dom::entry_node::EntryNode;
use crate::dom::page_snapshot::is_none;
use core::cell::Cell;
use core::ptr::NonNull;

use libgc_api::WeakImpl;
use libwebcommon_rust::infra::strings::normalize_newlines;

use crate::dom::element::Element;
use crate::dom::element::as_element;
use crate::dom::element_core::INPUT_TYPE_STATE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_CHECKBOX;
use crate::dom::element_core::INPUT_TYPE_STATE_EMAIL;
use crate::dom::element_core::INPUT_TYPE_STATE_FILE_UPLOAD;
use crate::dom::element_core::INPUT_TYPE_STATE_HIDDEN;
use crate::dom::element_core::INPUT_TYPE_STATE_NUMBER;
use crate::dom::element_core::INPUT_TYPE_STATE_RADIO_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_RANGE;
use crate::dom::element_core::INPUT_TYPE_STATE_RESET_BUTTON;
use crate::dom::element_kind_facts::HTML_ELEMENT_CATEGORIES;
use crate::dom::element_kind_facts::HTML_ELEMENT_IS_SUBMITTABLE;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::strings::push_units;
use crate::html::form_controls::is_disabled_form_control;
use crate::html::form_controls::is_submit_button;
use crate::html::form_controls::non_negative_attribute;
use crate::html::form_owner::is_form_associated_custom_element;
use crate::html::html_text_area_element;
use crate::html::input;
use crate::html::input_state;
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::has_attribute;
use crate::html::select;
use crate::html::text_control::TEXT_CONTROL_DIRTY_VALUE;
use crate::html::text_control::TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT;
use crate::html::text_control::TextControlCore;
use crate::html::text_control::text_control_core;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::OnMainThread;

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-being-missing
pub const VALIDITY_VALUE_MISSING: u16 = 1 << 0;
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-a-type-mismatch
pub const VALIDITY_TYPE_MISMATCH: u16 = 1 << 1;
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-a-pattern-mismatch
pub const VALIDITY_PATTERN_MISMATCH: u16 = 1 << 2;
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-being-too-long
pub const VALIDITY_TOO_LONG: u16 = 1 << 3;
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-being-too-short
pub const VALIDITY_TOO_SHORT: u16 = 1 << 4;
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-an-underflow
pub const VALIDITY_RANGE_UNDERFLOW: u16 = 1 << 5;
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-an-overflow
pub const VALIDITY_RANGE_OVERFLOW: u16 = 1 << 6;
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-a-step-mismatch
pub const VALIDITY_STEP_MISMATCH: u16 = 1 << 7;
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-bad-input
pub const VALIDITY_BAD_INPUT: u16 = 1 << 8;
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-a-custom-error
pub const VALIDITY_CUSTOM_ERROR: u16 = 1 << 9;
/// Every VALIDITY_* bit.
pub const VALIDITY_ALL: u16 = (1 << 10) - 1;
/// Asks for the checks to stop at the first constraint the element does not satisfy, for when only whether it
/// satisfies them all matters.
pub const VALIDITY_STOP_AT_FIRST: u16 = 1 << 15;

/// The constraint validation state of an element, in its rarer extras.
#[derive(Default)]
pub(crate) struct ConstraintValidationState {
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#custom-validity-error-message
    custom_validity_error_message: Cell<Option<ak::Utf16String>>,
    /// The validity flags of a form-associated custom element, as VALIDITY_* bits.
    /// https://html.spec.whatwg.org/multipage/custom-elements.html#face-validity-flags
    face_validity_flags: Cell<u16>,
    /// https://html.spec.whatwg.org/multipage/custom-elements.html#face-validation-message
    face_validation_message: Cell<Option<ak::Utf16String>>,
    /// https://html.spec.whatwg.org/multipage/custom-elements.html#face-validation-anchor
    face_validation_anchor: Cell<Option<WeakImpl>>,
}

impl libsnapshot_rust::field::AtRest for ConstraintValidationState {
    fn is_at_rest(&self) -> bool {
        is_none(&self.custom_validity_error_message)
            && self.face_validity_flags.get() == 0
            && is_none(&self.face_validation_message)
            && is_none(&self.face_validation_anchor)
    }
}

/// A copy of the string in `cell`, which stays there.
fn peek_string(cell: &Cell<Option<ak::Utf16String>>) -> Option<ak::Utf16String> {
    let string = cell.take();
    let copy = string.clone();
    cell.set(string);
    copy
}

/// The constraint validation state of `element`, if it keeps any.
#[inline(always)]
fn state<'a>(element: NodeRef) -> Option<&'a ConstraintValidationState> {
    Some(&rare_extras(element)?.rarer()?.constraint_validation)
}

/// The constraint validation state of `element`, which it is given if it keeps none yet.
fn ensure_state<'a>(main_thread: &mut MainThread<'_>, element: NodeRef) -> &'a ConstraintValidationState {
    &ensure_rare_extras(main_thread, element)
        .ensure_rarer()
        .constraint_validation
}

/// The custom validity error message of `element`, which is empty unless it was set.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#custom-validity-error-message
fn custom_validity_error_message(element: NodeRef) -> Option<ak::Utf16String> {
    peek_string(&state(element)?.custom_validity_error_message)
}

/// Sets the custom validity error message of `element` to `message`.
pub(crate) fn set_custom_validity_error_message(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    message: ak::Utf16String,
) {
    if message.is_empty() {
        if let Some(state) = state(element) {
            drop(state.custom_validity_error_message.take());
        }
        return;
    }
    ensure_state(main_thread, element)
        .custom_validity_error_message
        .set(Some(message));
}

/// The validation message of `element`, a form-associated custom element.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#face-validation-message
pub(crate) fn face_validation_message(element: NodeRef) -> ak::Utf16String {
    state(element)
        .and_then(|state| peek_string(&state.face_validation_message))
        .unwrap_or_else(|| ak::Utf16String::from_ascii(b""))
}

pub fn set_face_validity_flags(cx: impl OnMainThread, this: &NodeCell, flags: u16) {
    let (mut main_thread, element) = bindings::main_thread_and_node(cx, this);
    if flags == 0 && state(element).is_none() {
        return;
    }
    ensure_state(&mut main_thread, element).face_validity_flags.set(flags);
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#face-validation-message
pub fn set_face_validation_message(cx: impl OnMainThread, this: &NodeCell, message: ak::Utf16String) {
    let (mut main_thread, element) = bindings::main_thread_and_node(cx, this);
    if message.is_empty() {
        if let Some(state) = state(element) {
            drop(state.face_validation_message.take());
        }
        return;
    }
    ensure_state(&mut main_thread, element)
        .face_validation_message
        .set(Some(message));
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#face-validation-anchor
fn face_validation_anchor(element: NodeRef) -> Option<NodeRef> {
    // SAFETY: Only this module writes the field, never while it is read, and on the main thread.
    let anchor = unsafe { &*state(element)?.face_validation_anchor.as_ptr() };
    // SAFETY: The cell of a live weak reference is a live element.
    anchor
        .as_ref()?
        .cell()
        .map(|cell| unsafe { NodeRef::from_cell_unchecked(cell.cast()) })
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#face-validation-anchor
pub fn set_face_validation_anchor(cx: impl OnMainThread, this: &NodeCell, anchor: &NodeCell) {
    let (mut main_thread, element) = bindings::main_thread_and_node(cx, this);
    // SAFETY: The anchor is a live cell, and this runs on the main thread, which owns the heap.
    let anchor = unsafe { WeakImpl::for_cell(NonNull::from(anchor).cast()) };
    drop(
        ensure_state(&mut main_thread, element)
            .face_validation_anchor
            .replace(Some(anchor)),
    );
}

/// `flags`, with whether a text control with the attributes of `element` and an API value of that length is suffering
/// from being too long or too short, as far as `wanted` asks.
pub(crate) fn with_length_validity_flags(
    element: Element<'_>,
    core: &TextControlCore,
    wanted: u16,
    mut flags: u16,
    api_value_length: usize,
) -> u16 {
    if wanted & (VALIDITY_TOO_LONG | VALIDITY_TOO_SHORT) == 0
        || (wanted & VALIDITY_STOP_AT_FIRST != 0 && flags != 0)
        || !core.has(TEXT_CONTROL_DIRTY_VALUE)
        || !core.has(TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT)
    {
        return flags;
    }
    let length = i64::try_from(api_value_length).unwrap_or(i64::MAX);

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

/// Which of the VALIDITY_* bits in `wanted` `element`, a submittable element, is suffering from. Only what is wanted
/// is worked out, and with VALIDITY_STOP_AT_FIRST in `wanted` only up to the first constraint the element does not
/// satisfy.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#definitions
pub(crate) fn validity_flags(main_thread: &mut MainThread<'_>, element: NodeRef, wanted: u16) -> u16 {
    const RANGE_AND_STEP_FLAGS: u16 = VALIDITY_RANGE_UNDERFLOW | VALIDITY_RANGE_OVERFLOW | VALIDITY_STEP_MISMATCH;

    let stop_at_first = wanted & VALIDITY_STOP_AT_FIRST != 0;
    let state = state(element);
    let mut flags = match element.class_id() {
        NodeClassId::HTMLInputElement => {
            // NB: libweb_rust works out the constraints of the value and checkedness of the element, which are cheap,
            //     before C++ works out the rest.
            let mut flags = input_state::validity_flags(main_thread, element, wanted);
            if !(stop_at_first && flags != 0)
                && wanted & VALIDITY_VALUE_MISSING != 0
                && input_state::file_upload_suffering_from_being_missing(main_thread, element)
            {
                flags |= VALIDITY_VALUE_MISSING;
            }
            if !(stop_at_first && flags != 0)
                && wanted & VALIDITY_TYPE_MISMATCH != 0
                && input::suffering_from_a_type_mismatch(main_thread, element)
            {
                flags |= VALIDITY_TYPE_MISMATCH;
            }
            if !(stop_at_first && flags != 0)
                && wanted & VALIDITY_PATTERN_MISMATCH != 0
                && input::suffering_from_a_pattern_mismatch(main_thread, element)
            {
                flags |= VALIDITY_PATTERN_MISMATCH;
            }
            if !(stop_at_first && flags != 0) && wanted & RANGE_AND_STEP_FLAGS != 0 {
                flags |= input::range_and_step_validity_flags(main_thread, element, wanted);
            }
            if !(stop_at_first && flags != 0)
                && wanted & VALIDITY_BAD_INPUT != 0
                && input::suffering_from_bad_input(main_thread, element)
            {
                flags |= VALIDITY_BAD_INPUT;
            }
            flags
        }
        NodeClassId::HTMLTextAreaElement => html_text_area_element::validity_flags(main_thread, element, wanted),
        NodeClassId::HTMLSelectElement => {
            if wanted & VALIDITY_VALUE_MISSING != 0 && select::suffering_from_being_missing(main_thread, element) {
                VALIDITY_VALUE_MISSING
            } else {
                0
            }
        }
        // NB: Only the setValidity() method of ElementInternals sets the validity flags of an element, which is then a
        //     form-associated custom element.
        _ => state.map_or(0, |state| state.face_validity_flags.get() & !VALIDITY_CUSTOM_ERROR),
    };

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-a-custom-error
    // When a control's custom validity error message (as set by the element's setCustomValidity() method or
    // ElementInternals's setValidity() method) is not the empty string.
    if wanted & VALIDITY_CUSTOM_ERROR != 0
        && !(stop_at_first && flags != 0)
        && state.is_some_and(|state| peek_string(&state.custom_validity_error_message).is_some())
    {
        flags |= VALIDITY_CUSTOM_ERROR;
    }
    flags & wanted
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#candidate-for-constraint-validation
pub(crate) fn is_candidate_for_constraint_validation(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // A submittable element is a candidate for constraint validation except when a condition has barred the element
    // from constraint validation.
    if HTML_ELEMENT_CATEGORIES[element.class_id().index()] & HTML_ELEMENT_IS_SUBMITTABLE == 0
        && !is_form_associated_custom_element(element)
    {
        return false;
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#enabling-and-disabling-form-controls%3A-the-disabled-attribute%3Abarred-from-constraint-validation
    // If an element is disabled, it is barred from constraint validation.
    if is_disabled_form_control(main_thread, element) {
        return false;
    }

    // https://html.spec.whatwg.org/multipage/form-elements.html#the-datalist-element%3Abarred-from-constraint-validation
    // If an element has a datalist element ancestor, it is barred from constraint validation.
    let mut ancestor = element.parent();
    while let Some(node) = ancestor {
        if node.class_id() == NodeClassId::HTMLDataListElement {
            return false;
        }
        ancestor = node.parent();
    }

    let read = as_element(main_thread, element);
    match element.class_id() {
        NodeClassId::HTMLInputElement => {
            let type_state = element
                .element_core()
                .expect("an input element is an element")
                .class_state();
            // https://html.spec.whatwg.org/multipage/input.html#hidden-state-(type%3Dhidden)%3Abarred-from-constraint-validation
            // If an input element's type attribute is in the Hidden state, it is barred from constraint validation.
            // https://html.spec.whatwg.org/multipage/input.html#reset-button-state-(type%3Dreset)%3Abarred-from-constraint-validation
            // When an input element's type attribute is in the Reset Button state, the rules in this section apply.
            // The element is barred from constraint validation.
            // https://html.spec.whatwg.org/multipage/input.html#button-state-(type%3Dbutton)%3Abarred-from-constraint-validation
            // When an input element's type attribute is in the Button state, the rules in this section apply.
            // The element is barred from constraint validation.
            if matches!(
                type_state,
                INPUT_TYPE_STATE_HIDDEN | INPUT_TYPE_STATE_RESET_BUTTON | INPUT_TYPE_STATE_BUTTON
            ) {
                return false;
            }

            // https://html.spec.whatwg.org/multipage/input.html#the-readonly-attribute%3Abarred-from-constraint-validation
            // If the readonly attribute is specified on an input element, the element is barred from constraint
            // validation. This is the case even if the attribute does not apply to the element.
            if has_attribute(read, ak::fly_string_raw!("readonly")) {
                return false;
            }
        }
        // https://html.spec.whatwg.org/multipage/form-elements.html#the-button-element%3Abarred-from-constraint-validation
        // If the element is not a submit button, the element is barred from constraint validation.
        NodeClassId::HTMLButtonElement if !is_submit_button(main_thread, element) => return false,
        // https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element%3Abarred-from-constraint-validation
        // If the readonly attribute is specified on a textarea element, the element is barred from constraint
        // validation.
        NodeClassId::HTMLTextAreaElement if has_attribute(read, ak::fly_string_raw!("readonly")) => return false,
        _ => {}
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#custom-elements-core-concepts:barred-from-constraint-validation-2
    // If the readonly attribute is specified on a form-associated custom element, the element is barred from constraint
    // validation.
    if is_form_associated_custom_element(element) && has_attribute(read, ak::fly_string_raw!("readonly")) {
        return false;
    }

    true
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fv-valid
pub(crate) fn satisfies_its_constraints(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    validity_flags(main_thread, element, VALIDITY_ALL | VALIDITY_STOP_AT_FIRST) == 0
}

/// Whether `element` is a candidate for constraint validation that does not satisfy its constraints.
fn is_invalid_candidate(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    is_candidate_for_constraint_validation(main_thread, element) && !satisfies_its_constraints(main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-validationmessage
pub(crate) fn validation_message(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> ak::Utf16String {
    // 1. If this element is not a candidate for constraint validation or if this element satisfies its constraints,
    //    then return the empty string.
    if !is_candidate_for_constraint_validation(main_thread, element) {
        return ak::Utf16String::default();
    }
    let flags = validity_flags(main_thread, element, VALIDITY_ALL);
    if flags == 0 {
        return ak::Utf16String::default();
    }

    // 2. Return a suitably localized message that the user agent would show the user if this were the only form
    //    control with a validity constraint problem. If the user agent would not actually show a textual message in
    //    such a situation (e.g., it would show a graphical cue instead), then return a suitably localized message that
    //    expresses (one or more of) the validity constraint(s) that the control does not satisfy.

    // If the element is a candidate for constraint validation and is suffering from a custom error, then
    // the custom validity error message should be present in the return value.
    if flags & VALIDITY_CUSTOM_ERROR != 0 {
        return custom_validity_error_message(element).expect("an element suffering from a custom error has a message");
    }

    let input_type = (element.class_id() == NodeClassId::HTMLInputElement).then(|| input_state::type_state(element));
    if flags & VALIDITY_VALUE_MISSING != 0 {
        return ak::Utf16String::from_ascii(match input_type {
            Some(INPUT_TYPE_STATE_CHECKBOX) => b"Check this box to continue.",
            Some(INPUT_TYPE_STATE_RADIO_BUTTON) => b"Choose an option in this group.",
            Some(INPUT_TYPE_STATE_FILE_UPLOAD) => b"Choose a file to continue.",
            _ if element.class_id() == NodeClassId::HTMLSelectElement => b"Choose an item from the list.",
            _ => b"Complete this required field.",
        });
    }

    let read = as_element(main_thread, element);
    if flags & VALIDITY_TYPE_MISMATCH != 0 {
        return ak::Utf16String::from_ascii(match input_type {
            Some(INPUT_TYPE_STATE_EMAIL) if has_attribute(read, ak::fly_string_raw!("multiple")) => {
                b"Enter valid email addresses separated by commas."
            }
            Some(INPUT_TYPE_STATE_EMAIL) => b"Enter a valid email address.",
            _ => b"Enter a complete URL.",
        });
    }

    if flags & VALIDITY_PATTERN_MISMATCH != 0 {
        let mut message: Vec<u16> = "Use the requested format.".encode_utf16().collect();
        if let Some(title) =
            attribute_in_no_namespace(read, ak::fly_string_raw!("title")).filter(|title| !title.is_empty())
        {
            message.push(u16::from(b'\n'));
            push_units(&mut message, title.units());
        }
        return ak::Utf16String::from_utf16(&message);
    }

    if flags & (VALIDITY_TOO_LONG | VALIDITY_TOO_SHORT) != 0 {
        let (bound, name) = if flags & VALIDITY_TOO_LONG != 0 {
            ("at most", ak::fly_string_raw!("maxlength"))
        } else {
            ("at least", ak::fly_string_raw!("minlength"))
        };
        let limit = non_negative_attribute(read, name);
        let unit = if limit == 1 { "character" } else { "characters" };
        let length = if element.class_id() == NodeClassId::HTMLTextAreaElement {
            html_text_area_element::api_value_length(element)
        } else {
            text_control_core(&element).value().length_in_code_units()
        };
        return ak::Utf16String::from_utf8(&format!("Enter {bound} {limit} {unit}. You entered {length}."));
    }

    let underflow = flags & VALIDITY_RANGE_UNDERFLOW != 0;
    let limit = match input_type {
        Some(_) if underflow => input::minimum(main_thread, element),
        Some(_) if flags & VALIDITY_RANGE_OVERFLOW != 0 => input::maximum(main_thread, element),
        _ => None,
    };
    if let Some(limit) = limit {
        let mut limit = input::display_value(main_thread, element, limit);
        if limit.is_empty()
            && let Some(bound) = attribute(
                as_element(main_thread, element),
                if underflow {
                    ak::fly_string_raw!("min")
                } else {
                    ak::fly_string_raw!("max")
                },
            )
        {
            limit = String::from_utf16_lossy(&code_units(bound.units()));
        }
        let message = if matches!(input_type, Some(INPUT_TYPE_STATE_NUMBER | INPUT_TYPE_STATE_RANGE)) {
            let bound = if underflow { "at least" } else { "at most" };
            format!("Enter a value of {bound} {limit}.")
        } else {
            let bound = if underflow { "later" } else { "earlier" };
            format!("Use {limit} or {bound}.")
        };
        return ak::Utf16String::from_utf8(&message);
    }

    if input_type.is_some() && flags & VALIDITY_STEP_MISMATCH != 0 {
        let [lower, upper] = input::nearest_step_values(main_thread, element);
        let suggestion = match (lower, upper) {
            (Some(a), Some(b)) if a != b => Some(format!("{a} or {b}")),
            (Some(value), _) | (_, Some(value)) => Some(value),
            _ => None,
        };
        if let Some(suggestion) = suggestion {
            return ak::Utf16String::from_utf8(&format!("This value is not allowed. Try {suggestion}."));
        }
    }

    if flags & VALIDITY_BAD_INPUT != 0 && input_type == Some(INPUT_TYPE_STATE_NUMBER) {
        ak::Utf16String::from_ascii(b"Enter a valid number.")
    } else {
        ak::Utf16String::from_ascii(b"Enter a complete, valid value.")
    }
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#check-validity-steps
pub(crate) fn check_validity_steps(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    // 1. If element is a candidate for constraint validation and does not satisfy its constraints
    if is_invalid_candidate(main_thread, element) {
        // 1. Fire an event named invalid at element, with the cancelable attribute initialized to true
        fire_an_event(main_thread, element, INVALID, EVENT_INIT_CANCELABLE);
        // 2. Return false.
        return false;
    }
    true
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#report-validity-steps
pub(crate) fn report_validity_steps(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    // 1. If element is a candidate for constraint validation and does not satisfy its constraints, then:
    if is_invalid_candidate(main_thread, element) {
        // 1. Let report be the result of firing an event named invalid at element, with the cancelable attribute
        //    initialized to true.
        let report = fire_an_event(main_thread, element, INVALID, EVENT_INIT_CANCELABLE);

        // 2. If report is true, then report the problems with the constraints of this element to the user. When
        //    reporting the problem with the constraints to the user, the user agent may run the focusing steps for
        //    element, and may change the scrolling position of the document, or perform some other action that brings
        //    element to the user's attention. User agents may report more than one constraint violation, if element
        //    suffers from multiple problems at once.
        if report {
            hooks::show_validation_message(main_thread, element);
        }

        // 3. Return false.
        return false;
    }

    // 2. Return true.
    true
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-setcustomvalidity
pub(crate) fn set_custom_validity(main_thread: &mut MainThread<'_>, element: NodeRef, error: &[u16]) {
    // The setCustomValidity(error) method steps are:

    // 1. Set error to the result of normalizing newlines given error.
    let error = normalize_newlines(error);

    // 2. Set the custom validity error message to error.
    set_custom_validity_error_message(main_thread, element, error);

    // AD-HOC: Setting a custom validity error changes which validity pseudo-classes match.
    invalidate_after_validity_change(main_thread, element);
}

/// The validation message that C++ shows the user for `element`, which passes to the caller as a raw reference.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_validation_message_to_show(element: EntryNode<'_>) -> usize {
    let (mut main_thread, element) = element.enter_to_run_script();
    if is_form_associated_custom_element(element) {
        return face_validation_message(element).into_raw();
    }
    validation_message(&mut main_thread, element).into_raw()
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_face_validation_anchor(element: EntryNode<'_>) -> *const NodeCell {
    let (_, element) = element.enter();
    face_validation_anchor(element).map_or(core::ptr::null(), |anchor| anchor.cell() as *const NodeCell)
}
