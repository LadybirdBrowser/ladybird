/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLSelectElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-elements.html#htmlselectelement

use ak::Utf16String;
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::dom_node::DomNode;
use crate::bindings::{CallContext, WebIdlResult};

pub(crate) use super::form_associated_element::form;

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-size
pub(crate) fn size(this: &DomNode, _: &mut CallContext) -> WebIdlResult<u32> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::select_size(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-size
pub(crate) fn set_size(this: &DomNode, _: &mut CallContext, value: u32) -> WebIdlResult<()> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_select_size(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-type
pub(crate) fn r#type(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::select_type(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
pub(crate) fn selected_index(this: &DomNode, _: &mut CallContext) -> WebIdlResult<i32> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::select_selected_index(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
pub(crate) fn set_selected_index(this: &DomNode, _: &mut CallContext, value: i32) -> WebIdlResult<()> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_select_selected_index(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-value
pub(crate) fn value(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::select_value(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-value
pub(crate) fn set_value(this: &DomNode, _: &mut CallContext, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_select_value(this.cell(), &value) };
    Ok(())
}
