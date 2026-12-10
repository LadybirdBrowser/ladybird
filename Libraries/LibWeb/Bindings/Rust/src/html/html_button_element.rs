/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLButtonElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-elements.html#htmlbuttonelement

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, ButtonMember, ReflectedElementAttribute};

use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::node::node_of;

pub(crate) use super::form_associated_element::{
    check_validity, form, form_action, report_validity, set_custom_validity, set_form_action, validation_message,
    validity, will_validate,
};
pub(crate) use super::popover_target_attributes::{popover_target_element, set_popover_target_element};

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-button-commandforelement
pub(crate) fn command_for_element(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live button element, and the bindings run on the main thread.
    Ok(
        unsafe { dom_bindings::attr_associated_element(this.cell(), ReflectedElementAttribute::CommandFor) }
            .map(node_of),
    )
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-button-commandforelement
pub(crate) fn set_command_for_element(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    value: Option<DomNode>,
) -> WebIdlResult<()> {
    // SAFETY: The nodes are live, the value an element, and the bindings run on the main thread.
    unsafe {
        dom_bindings::set_attr_associated_element(
            this.cell(),
            ReflectedElementAttribute::CommandFor,
            value.as_ref().map(DomNode::cell),
        );
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-button-command
pub(crate) fn command(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live button element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::button_member(this.cell(), ButtonMember::Command) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-button-command
pub(crate) fn set_command(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live button element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_button_member(this.cell(), ButtonMember::Command, value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-button-type
pub(crate) fn r#type(this: &DomNode, _: &CallContext) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live button element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::button_member(this.cell(), ButtonMember::Type) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-button-type
pub(crate) fn set_type(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live button element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_button_member(this.cell(), ButtonMember::Type, value) };
    Ok(())
}
