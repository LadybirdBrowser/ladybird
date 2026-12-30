/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLFormElement that are implemented in Rust, https://html.spec.whatwg.org/multipage/forms.html#htmlformelement

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, RequestSubmitError};

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#selectionmode
pub(crate) use libweb_rust::dom::bindings::SelectionMode;

use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, cell_from_abi, interface_cell};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::dom_token_list::DOMTokenList;
use crate::html::html_form_controls_collection::HTMLFormControlsCollection;

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-action
pub(crate) fn action(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::form_element_action(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-action
pub(crate) fn set_action(this: &DomNode, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    dom_bindings::set_form_element_action(cx, this.cell(), value.into());
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-rellist
pub(crate) fn rel_list(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    Ok(interface_cell(&dom_bindings::form_element_rel_list(cx, this.cell())).object())
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-elements
pub(crate) fn elements(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLFormControlsCollection>> {
    let collection = dom_bindings::form_element_elements(cx, this.cell());
    // SAFETY: The form keeps the cell of the HTMLFormControlsCollection alive.
    Ok(unsafe { cell_from_abi(collection.as_ptr()) })
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-length
pub(crate) fn length(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(dom_bindings::form_element_length(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-submit
pub(crate) fn submit(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    dom_bindings::form_element_submit(cx, this.cell());
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-requestsubmit
pub(crate) fn request_submit(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    submitter: Option<DomNode>,
) -> WebIdlResult<()> {
    match dom_bindings::form_element_request_submit(cx, this.cell(), submitter.as_ref().map(DomNode::cell)) {
        Ok(()) => Ok(()),
        Err(RequestSubmitError::NotASubmitButton) => Err(Exception::type_error("The submitter is not a submit button")),
        Err(RequestSubmitError::NotOwnedByForm) => Err(Exception::dom(
            "NotFoundError",
            "The submitter is not owned by this form element",
        )),
    }
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-reset
pub(crate) fn reset(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    dom_bindings::form_element_reset(cx, this.cell());
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-checkvalidity
pub(crate) fn check_validity(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(dom_bindings::form_element_check_validity(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-reportvalidity
pub(crate) fn report_validity(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(dom_bindings::form_element_report_validity(cx, this.cell()))
}
