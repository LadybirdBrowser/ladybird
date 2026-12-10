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
pub(crate) fn action(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live form element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::form_element_action(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-action
pub(crate) fn set_action(this: &DomNode, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    // SAFETY: The node is a live form element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_form_element_action(this.cell(), value.into()) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-rellist
pub(crate) fn rel_list(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    // SAFETY: The node is a live form element, and the bindings run on the main thread.
    let list = unsafe { dom_bindings::form_element_rel_list(this.cell()) };
    // SAFETY: The element keeps the DOMTokenList, a cell of an interface implemented in Rust, alive.
    Ok(unsafe { cell_from_abi(list.as_ptr()) })
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-elements
pub(crate) fn elements(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // SAFETY: The node is a live form element, and the bindings run on the main thread.
    let collection = unsafe { dom_bindings::form_element_elements(this.cell()) };
    // SAFETY: The form keeps the collection alive, a Bindings::GCAllocatedWrappable whose wrapper is a wrapper of an
    //         HTMLFormControlsCollection.
    Ok(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, collection)) })
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-length
pub(crate) fn length(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // SAFETY: The node is a live form element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::form_element_length(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-submit
pub(crate) fn submit(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live form element, and the bindings run on the main thread.
    unsafe { dom_bindings::form_element_submit(this.cell()) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-requestsubmit
pub(crate) fn request_submit(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    submitter: Option<DomNode>,
) -> WebIdlResult<()> {
    // SAFETY: The node is a live form element, the submitter a live node, and the bindings run on the main thread.
    match unsafe { dom_bindings::form_element_request_submit(this.cell(), submitter.as_ref().map(DomNode::cell)) } {
        Ok(()) => Ok(()),
        Err(RequestSubmitError::NotASubmitButton) => Err(Exception::type_error("The submitter is not a submit button")),
        Err(RequestSubmitError::NotOwnedByForm) => Err(dom_exception(
            "NotFoundError",
            "The submitter is not owned by this form element",
        )),
    }
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-reset
pub(crate) fn reset(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live form element, and the bindings run on the main thread.
    unsafe { dom_bindings::form_element_reset(this.cell()) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-checkvalidity
pub(crate) fn check_validity(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The node is a live form element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::form_element_check_validity(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-reportvalidity
pub(crate) fn report_validity(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The node is a live form element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::form_element_report_validity(this.cell()) })
}
