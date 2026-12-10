/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members that the interfaces of the listed form-associated elements share and that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-associated-element, and the
//! constraint validation API of the submittable elements,
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#the-constraint-validation-api

use ak::Utf16String;
use libweb_rust::dom::bindings as dom_bindings;

use super::validity_state::ValidityState;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::dom::node::node_of;

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fae-form
pub(crate) fn form(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live listed form-associated element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::form_associated_element_form(this.cell()) }.map(node_of))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-formaction
pub(crate) fn form_action(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live button or input element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::form_associated_element_form_action(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-formaction
pub(crate) fn set_form_action(this: &DomNode, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    // SAFETY: The node is a live button or input element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_form_associated_element_form_action(this.cell(), value.into()) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-willvalidate
pub(crate) fn will_validate(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The node is a live submittable element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::constraint_validation_will_validate(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-validity
pub(crate) fn validity(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ValidityState>> {
    // The validity attribute's getter must return a ValidityState object that represents the validity states of this
    // element. This object is live.
    Ok(ValidityState::create(cx.vm(), *this))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-validationmessage
pub(crate) fn validation_message(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live submittable element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::constraint_validation_validation_message(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-checkvalidity
pub(crate) fn check_validity(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The node is a live submittable element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::constraint_validation_check_validity(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-reportvalidity
pub(crate) fn report_validity(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The node is a live submittable element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::constraint_validation_report_validity(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-setcustomvalidity
pub(crate) fn set_custom_validity(this: &DomNode, _: &BrandedCallContext<'_>, error: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live submittable element, and the bindings run on the main thread.
    unsafe { dom_bindings::constraint_validation_set_custom_validity(this.cell(), &error) };
    Ok(())
}
