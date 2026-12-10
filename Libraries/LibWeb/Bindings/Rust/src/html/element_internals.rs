/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of ElementInternals that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/custom-elements.html#elementinternals

use ak::Utf16String;
use libjs_rust::api::wrappable_of;
use libweb_rust::dom::bindings::{
    self as dom_bindings, ShadowRootFlag, VALIDITY_BAD_INPUT, VALIDITY_CUSTOM_ERROR, VALIDITY_PATTERN_MISMATCH,
    VALIDITY_RANGE_OVERFLOW, VALIDITY_RANGE_UNDERFLOW, VALIDITY_STEP_MISMATCH, VALIDITY_TOO_LONG, VALIDITY_TOO_SHORT,
    VALIDITY_TYPE_MISMATCH, VALIDITY_VALUE_MISSING,
};
use libweb_rust::dom::node::NodeCell;
use libwebcommon_rust::infra::strings::normalize_newlines;

use super::custom_state_set::CustomStateSet;
use super::validity_state::ValidityState;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::document_or_shadow_root::{NodeObject, node_object, states_set};
use crate::dom::node::node_of;

/// https://html.spec.whatwg.org/multipage/custom-elements.html#validitystateflags
#[derive(Default)]
pub(crate) struct ValidityStateFlags {
    pub(crate) value_missing: bool,
    pub(crate) type_mismatch: bool,
    pub(crate) pattern_mismatch: bool,
    pub(crate) too_long: bool,
    pub(crate) too_short: bool,
    pub(crate) range_underflow: bool,
    pub(crate) range_overflow: bool,
    pub(crate) step_mismatch: bool,
    pub(crate) bad_input: bool,
    pub(crate) custom_error: bool,
}

impl ValidityStateFlags {
    /// The VALIDITY_* bits of libweb_rust of the flags that are true.
    fn bits(&self) -> u16 {
        [
            (self.value_missing, VALIDITY_VALUE_MISSING),
            (self.type_mismatch, VALIDITY_TYPE_MISMATCH),
            (self.pattern_mismatch, VALIDITY_PATTERN_MISMATCH),
            (self.too_long, VALIDITY_TOO_LONG),
            (self.too_short, VALIDITY_TOO_SHORT),
            (self.range_underflow, VALIDITY_RANGE_UNDERFLOW),
            (self.range_overflow, VALIDITY_RANGE_OVERFLOW),
            (self.step_mismatch, VALIDITY_STEP_MISMATCH),
            (self.bad_input, VALIDITY_BAD_INPUT),
            (self.custom_error, VALIDITY_CUSTOM_ERROR),
        ]
        .into_iter()
        .filter(|(value, _)| *value)
        .fold(0, |bits, (_, bit)| bits | bit)
    }
}

unsafe extern "C" {
    fn web_html_element_internals_set_validation_anchor(element: *const NodeCell, anchor: *const NodeCell);
}

/// The target element of the ElementInternals that the wrapper `this` wraps.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#internals-target
#[inline(always)]
fn target_element(this: &CppInterface) -> DomNode {
    let internals = wrappable_of(&this.wrapper()).expect("a wrapper of an ElementInternals wraps one");
    // SAFETY: The wrapper keeps the ElementInternals alive, which keeps its target element alive.
    unsafe { DomNode::from_cell(dom_bindings::element_internals_target_element(internals)) }
}

/// The exception that the members of ElementInternals throw where the target element is not a form-associated custom
/// element.
fn not_a_form_associated_custom_element() -> Exception {
    dom_exception("NotSupportedError", "Element is not a form-associated custom element")
}

/// The target element of `this`, or the "NotSupportedError" DOMException where it is not a form-associated custom
/// element.
#[inline(always)]
fn form_associated_custom_target_element(this: &CppInterface) -> WebIdlResult<DomNode> {
    let element = target_element(this);
    // SAFETY: The element is live, and the bindings run on the main thread.
    if !unsafe { dom_bindings::is_form_associated_custom_element(element.cell()) } {
        return Err(not_a_form_associated_custom_element());
    }
    Ok(element)
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-elementinternals-shadowroot
pub(crate) fn shadow_root(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // 1. Let target be this's target element.
    let target = target_element(this);

    // 2. If target is not a shadow host, then return null.
    // 3. Let shadow be target's shadow root.
    // SAFETY: The element is live, and the bindings run on the main thread.
    let Some(shadow) = (unsafe { dom_bindings::shadow_root(target.cell()) }) else {
        return Ok(None);
    };

    // 4. If shadow's available to element internals is false, then return null.
    // SAFETY: As above.
    if !unsafe { dom_bindings::shadow_root_flag(shadow, ShadowRootFlag::AvailableToElementInternals) } {
        return Ok(None);
    }

    // 5. Return shadow.
    Ok(Some(node_of(shadow)))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-elementinternals-form
pub(crate) fn form(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // Form-associated custom elements don't have form IDL attribute. Instead, their ElementInternals object has a form
    // IDL attribute. On getting, it must throw a "NotSupportedError" DOMException if the target element is not a
    // form-associated custom element. Otherwise, it must return the element's form owner, or null if there isn't one.
    let element = form_associated_custom_target_element(this)?;
    // SAFETY: The element is a live form-associated custom element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::form_associated_element_form(element.cell()) }.map(node_of))
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-elementinternals-setvalidity
pub(crate) fn set_validity(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
    flags: ValidityStateFlags,
    message: Option<Utf16String>,
    anchor: Option<DomNode>,
) -> WebIdlResult<()> {
    // 1. Let element be this's target element.
    // 2. If element is not a form-associated custom element, then throw a "NotSupportedError" DOMException.
    let element = form_associated_custom_target_element(this)?;

    // 3. If message is not given, then set it to the empty string.
    let message = message.unwrap_or_default();

    // 4. If flags contains one or more true values and message is the empty string, then throw a TypeError.
    let flags = flags.bits();
    if flags != 0 && message.is_empty() {
        return Err(Exception::type_error("Invalid flag(s) and empty message"));
    }

    // 5. Set message to the result of normalizing newlines given message.
    let message = normalize_newlines(&message.to_utf16());

    // 6. For each entry flag → value of flags, set element's validity flag with the name flag to value.
    // 7. Set element's validation message to the empty string if all of element's validity flags are false; otherwise
    //    to message.
    // 8. If element's customError validity flag is true, then set element's custom validity error message to element's
    //    validation message. Otherwise, set element's custom validity error message to the empty string.
    // SAFETY: The element is a live form-associated custom element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_face_validity(element.cell(), flags, message) };

    // 9. If anchor is not given, then set it to element.
    let anchor = match anchor {
        None => element,
        // 10. Otherwise, if anchor is not a shadow-including inclusive descendant of element, then throw a
        //     "NotFoundError" DOMException.
        // SAFETY: The nodes are live, and the bindings run on the main thread.
        Some(anchor)
            if !unsafe { dom_bindings::is_shadow_including_inclusive_ancestor_of(element.cell(), anchor.cell()) } =>
        {
            return Err(dom_exception(
                "NotFoundError",
                "Anchor is not a shadow-including descendant of element",
            ));
        }
        Some(anchor) => anchor,
    };

    // 11. Set element's validation anchor to anchor.
    // SAFETY: The element is a live form-associated custom element, and the anchor is a live HTML element.
    unsafe { web_html_element_internals_set_validation_anchor(element.cell(), anchor.cell()) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-elementinternals-willvalidate
pub(crate) fn will_validate(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // The willValidate attribute of ElementInternals interface, on getting, must throw a "NotSupportedError"
    // DOMException if the target element is not a form-associated custom element. Otherwise, it must return true if
    // the target element is a candidate for constraint validation, and false otherwise.
    let element = form_associated_custom_target_element(this)?;
    // SAFETY: The element is a live form-associated custom element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::constraint_validation_will_validate(element.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-elementinternals-validity
pub(crate) fn validity(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ValidityState>> {
    // The validity attribute of ElementInternals interface, on getting, must throw a "NotSupportedError" DOMException
    // if the target element is not a form-associated custom element. Otherwise, it must return a ValidityState object
    // that represents the validity states of the target element. This object is live.
    let element = form_associated_custom_target_element(this)?;
    Ok(ValidityState::create(cx.vm(), element))
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-elementinternals-validationmessage
pub(crate) fn validation_message(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // 1. Let element be this's target element.
    // 2. If element is not a form-associated custom element, then throw a "NotSupportedError" DOMException.
    let element = form_associated_custom_target_element(this)?;

    // 3. Return element's validation message.
    // SAFETY: The element is a live form-associated custom element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::face_validation_message(element.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-elementinternals-checkvalidity
pub(crate) fn check_validity(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // 1. Let element be this ElementInternals's target element.
    // 2. If element is not a form-associated custom element, then throw a "NotSupportedError" DOMException.
    let element = form_associated_custom_target_element(this)?;

    // 3. Run the check validity steps on element.
    // SAFETY: The element is a live form-associated custom element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::constraint_validation_check_validity(element.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-elementinternals-reportvalidity
pub(crate) fn report_validity(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // 1. Let element be this ElementInternals's target element.
    // 2. If element is not a form-associated custom element, then throw a "NotSupportedError" DOMException.
    let element = form_associated_custom_target_element(this)?;

    // 3. Run the report validity steps on element.
    // SAFETY: The element is a live form-associated custom element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::constraint_validation_report_validity(element.cell()) })
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-elementinternals-labels
pub(crate) fn labels(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // Form-associated custom elements don't have a labels IDL attribute. Instead, their ElementInternals object has a
    // labels IDL attribute. On getting, it must throw a "NotSupportedError" DOMException if the target element is not a
    // form-associated custom element. Otherwise, it must return that NodeList object, and that same value must always
    // be returned.
    let element = form_associated_custom_target_element(this)?;
    Ok(node_object(&element, cx, NodeObject::Labels).expect("a form-associated custom element is labelable"))
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-elementinternals-states
pub(crate) fn states(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<CustomStateSet>> {
    // The states getter steps are to return this's target element's states set.
    Ok(states_set(&target_element(this)))
}
