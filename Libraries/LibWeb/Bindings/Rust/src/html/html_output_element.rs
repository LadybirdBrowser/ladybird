/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLOutputElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-elements.html#htmloutputelement

use ak::Utf16String;
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::interface::cell_from_abi;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::dom_token_list::DOMTokenList;

pub(crate) use super::form_associated_element::{
    check_validity, form, report_validity, set_custom_validity, validation_message, validity, will_validate,
};

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-htmlfor
pub(crate) fn html_for(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    // SAFETY: The node is a live output element, and the bindings run on the main thread.
    let list = unsafe { dom_bindings::output_element_html_for(this.cell()) };
    // SAFETY: The element keeps the DOMTokenList, a cell of an interface implemented in Rust, alive.
    Ok(unsafe { cell_from_abi(list.as_ptr()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-type
pub(crate) fn r#type(_: &DomNode, _: &CallContext) -> WebIdlResult<Utf16String> {
    // The type IDL attribute must return the string "output".
    Ok(Utf16String::from_ascii(b"output"))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-defaultvalue
pub(crate) fn default_value(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live output element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::output_element_default_value(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-defaultvalue
pub(crate) fn set_default_value(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live output element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_output_element_default_value(this.cell(), &value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-value
pub(crate) fn value(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live output element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::output_element_value(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-value
pub(crate) fn set_value(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live output element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_output_element_value(this.cell(), &value) };
    Ok(())
}
