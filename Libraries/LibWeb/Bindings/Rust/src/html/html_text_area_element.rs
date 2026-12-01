/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLTextAreaElement that are implemented in Rust.

pub(crate) use super::form_associated_element::{
    check_validity, form, report_validity, set_custom_validity, validation_message, validity, will_validate,
};

use ak::Utf16String;
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::dom_node::DomNode;
use crate::bindings::{CallContext, WebIdlResult};

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
pub(crate) fn default_value(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live textarea element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::text_area_default_value(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
pub(crate) fn set_default_value(this: &DomNode, _: &mut CallContext, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_area_set_default_value(this.cell(), &value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
pub(crate) fn value(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live textarea element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::text_area_value(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
pub(crate) fn set_value(this: &DomNode, _: &mut CallContext, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_area_set_value(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-textlength
pub(crate) fn text_length(this: &DomNode, _: &mut CallContext) -> WebIdlResult<u32> {
    // SAFETY: The node is a live textarea element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::text_area_text_length(this.cell()) })
}
