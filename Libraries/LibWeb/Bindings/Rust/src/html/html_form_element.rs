/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLFormElement that are implemented in Rust, https://html.spec.whatwg.org/multipage/forms.html#htmlformelement

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{MarkedVec, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, RequestSubmitError};

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#selectionmode
pub(crate) use libweb_rust::dom::bindings::SelectionMode;

use crate::bindings::conversions::{CppInterface, UsvString};
use crate::bindings::dom_node::{DomNode, dom_exception, wrap_wrappable};
use crate::bindings::interface::{Ref, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::dom_token_list::DOMTokenList;
use crate::dom::element::CppElement;

unsafe extern "C" {
    fn web_html_form_element_submittable_elements(
        form: *mut c_void,
        elements: *mut c_void,
        on_element: unsafe extern "C" fn(*mut c_void, *mut c_void),
    );
}

unsafe extern "C" fn on_element(elements: *mut c_void, element: *mut c_void) {
    // SAFETY: elements is the list of the caller, and LibWeb passes a live Element.
    unsafe { (*elements.cast::<MarkedVec<'_, CppElement>>()).push(CppElement::from_raw(element)) };
}

/// https://html.spec.whatwg.org/multipage/forms.html#the-form-element
#[derive(Clone, Copy)]
pub(crate) struct CppHTMLFormElement(CppInterface);

impl CppHTMLFormElement {
    /// # Safety
    ///
    /// `form` must be the wrapper of an HTMLFormElement.
    pub(crate) unsafe fn from_interface(form: CppInterface) -> Self {
        Self(form)
    }

    pub(crate) fn interface(self) -> CppInterface {
        self.0
    }

    /// The submittable elements whose form owner is the form, in tree order.
    pub(crate) fn submittable_elements<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, CppElement> {
        let elements = MarkedVec::new(vm);
        // SAFETY: The form is live, and the list outlives the call.
        unsafe {
            web_html_form_element_submittable_elements(
                self.0.cell_ptr().as_ptr(),
                (&raw const elements).cast_mut().cast(),
                on_element,
            );
        }
        elements
    }
}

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
    let list = dom_bindings::form_element_rel_list(cx, this.cell());
    // SAFETY: The element keeps the DOMTokenList, a cell of an interface implemented in Rust, alive.
    Ok(unsafe { cell_from_abi(list.as_ptr()) })
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-elements
pub(crate) fn elements(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    let collection = dom_bindings::form_element_elements(cx, this.cell());
    // SAFETY: The form keeps the collection alive, a Bindings::GCAllocatedWrappable whose wrapper is a wrapper of an
    //         HTMLFormControlsCollection.
    Ok(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, collection)) })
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
        Err(RequestSubmitError::NotOwnedByForm) => Err(dom_exception(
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
