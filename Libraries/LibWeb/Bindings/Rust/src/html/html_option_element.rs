/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLOptionElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-elements.html#htmloptionelement

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, OptionMember};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{
    DomNode, LegacyFactoryFunctionElement, check_validity, create_element_for_legacy_factory_function,
    current_global_object_associated_document, set_an_attribute_value,
};
use crate::bindings::world::BrandedCallContext;
use crate::dom::node::node_of;

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option
pub(crate) fn option(
    cx: &BrandedCallContext<'_>,
    text: Utf16String,
    value: Option<Utf16String>,
    default_selected: bool,
    selected: bool,
) -> WebIdlResult<DomNode> {
    // 1. Let document be the current global object's associated Document.
    let document = current_global_object_associated_document(cx);

    // 2. Let option be the result of creating an element given document, "option", and the HTML namespace.
    let option = create_element_for_legacy_factory_function(document, LegacyFactoryFunctionElement::Option);

    // 3. If text is not the empty string, then append to option a new Text node whose data is text.
    if !text.is_empty() {
        // SAFETY: The node is wrapped before anything calls into C++.
        let text_node = node_of(unsafe { dom_bindings::create_text_node(cx, document.cell(), text) });
        check_validity(dom_bindings::pre_insert(cx, option.cell(), text_node.cell(), None))?;
    }

    // 4. If value is given, then set an attribute value for option using "value" and value.
    if let Some(value) = value {
        set_an_attribute_value(option, cx, "value", value);
    }

    // 5. If defaultSelected is true, then set an attribute value for option using "selected" and the empty string.
    if default_selected {
        set_an_attribute_value(option, cx, "selected", Utf16String::default());
    }

    // 6. If selected is true, then set option's selectedness to true; otherwise set its selectedness to false (even if
    //    defaultSelected is true).
    dom_bindings::option_set_selectedness(cx, option.cell(), selected);

    // 7. Return option.
    Ok(option)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-form
pub(crate) fn form(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::option_form(cx, this.cell()) }.map(node_of))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-label
pub(crate) fn label(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::option_member(cx, this.cell(), OptionMember::Label))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-label
pub(crate) fn set_label(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    dom_bindings::set_option_member(cx, this.cell(), OptionMember::Label, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
pub(crate) fn selected(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(dom_bindings::option_selected(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
pub(crate) fn set_selected(this: &DomNode, cx: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    dom_bindings::set_option_selected(cx, this.cell(), value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-value
pub(crate) fn value(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::option_member(cx, this.cell(), OptionMember::Value))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-value
pub(crate) fn set_value(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    dom_bindings::set_option_member(cx, this.cell(), OptionMember::Value, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-text
pub(crate) fn text(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::option_member(cx, this.cell(), OptionMember::Text))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-text
pub(crate) fn set_text(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    dom_bindings::set_option_member(cx, this.cell(), OptionMember::Text, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-index
pub(crate) fn index(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    Ok(dom_bindings::option_index(cx, this.cell()))
}
