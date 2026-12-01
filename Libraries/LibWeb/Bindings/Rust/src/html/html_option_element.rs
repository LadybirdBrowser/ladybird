/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLOptionElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-elements.html#htmloptionelement

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, OptionMember};

use crate::bindings::dom_node::DomNode;
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::node::node_of;

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-form
pub(crate) fn form(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live option element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::option_form(this.cell()) }.map(node_of))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-label
pub(crate) fn label(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live option element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::option_member(this.cell(), OptionMember::Label) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-label
pub(crate) fn set_label(this: &DomNode, _: &mut CallContext, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live option element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_option_member(this.cell(), OptionMember::Label, value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
pub(crate) fn selected(this: &DomNode, _: &mut CallContext) -> WebIdlResult<bool> {
    // SAFETY: The node is a live option element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::option_selected(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
pub(crate) fn set_selected(this: &DomNode, _: &mut CallContext, value: bool) -> WebIdlResult<()> {
    // SAFETY: The node is a live option element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_option_selected(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-value
pub(crate) fn value(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live option element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::option_member(this.cell(), OptionMember::Value) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-value
pub(crate) fn set_value(this: &DomNode, _: &mut CallContext, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live option element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_option_member(this.cell(), OptionMember::Value, value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-text
pub(crate) fn text(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live option element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::option_member(this.cell(), OptionMember::Text) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-text
pub(crate) fn set_text(this: &DomNode, _: &mut CallContext, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live option element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_option_member(this.cell(), OptionMember::Text, value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-index
pub(crate) fn index(this: &DomNode, _: &mut CallContext) -> WebIdlResult<i32> {
    // SAFETY: The node is a live option element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::option_index(this.cell()) })
}
