/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLSelectElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-elements.html#htmlselectelement

pub(crate) use super::autocomplete_element::{autocomplete, set_autocomplete};
use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, CollectionFilter, OptionsAddBefore, OptionsException};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use super::html_options_collection::HTMLElementOrLong;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, dom_exception, kept_collection, validity_exception};
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::html_collection::HTMLCollection;
use crate::dom::node::node_of;
use crate::html::html_options_collection::HTMLOptionsCollection;

pub(crate) use super::form_associated_element::{
    check_validity, form, report_validity, set_custom_validity, validation_message, validity, will_validate,
};
pub(crate) use super::html_label_element::labels;

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-size
pub(crate) fn size(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(dom_bindings::select_size(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-size
pub(crate) fn set_size(this: &DomNode, cx: &BrandedCallContext<'_>, value: u32) -> WebIdlResult<()> {
    dom_bindings::set_select_size(cx, this.cell(), value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-type
pub(crate) fn r#type(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::select_type(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
pub(crate) fn selected_index(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    Ok(dom_bindings::select_selected_index(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
pub(crate) fn set_selected_index(this: &DomNode, cx: &BrandedCallContext<'_>, value: i32) -> WebIdlResult<()> {
    dom_bindings::set_select_selected_index(cx, this.cell(), value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-value
pub(crate) fn value(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::select_value(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-value
pub(crate) fn set_value(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    dom_bindings::set_select_value(cx, this.cell(), &value);
    Ok(())
}

/// The exception that a member of HTMLOptionsCollection or HTMLSelectElement throws.
pub(crate) fn options_exception(exception: OptionsException) -> Exception {
    match exception {
        OptionsException::HierarchyRequestError(message) => dom_exception("HierarchyRequestError", message),
        OptionsException::NotFoundError(message) => dom_exception("NotFoundError", message),
        OptionsException::PreInsert(validity) => validity_exception(validity),
    }
}

/// Runs add() on the options collection of `select`, or on `select` itself, as `of_select` says.
pub(crate) fn add_to_options(
    select: &NodeCell,
    cx: &BrandedCallContext<'_>,
    element: &CppInterface,
    before: Option<&HTMLElementOrLong>,
    of_select: bool,
) -> WebIdlResult<()> {
    let html_element = |object: &CppInterface| {
        DomNode::of_wrapper(&object.wrapper(), NodeClassId::HTMLElement).expect("the argument is an HTML element")
    };
    let element = html_element(element);
    let before_element = match before {
        Some(HTMLElementOrLong::HTMLElement(before)) => Some(html_element(before)),
        _ => None,
    };
    let before = match (before, &before_element) {
        (Some(HTMLElementOrLong::Long(index)), _) => OptionsAddBefore::Index(*index),
        (_, Some(before_element)) => OptionsAddBefore::Element(before_element.cell()),
        _ => OptionsAddBefore::Null,
    };
    dom_bindings::select_options_add(cx, select, element.cell(), before, of_select).map_err(options_exception)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-options
pub(crate) fn options(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLOptionsCollection>> {
    Ok(kept_collection(this, cx, CollectionFilter::SelectOptions))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-length
pub(crate) fn length(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(dom_bindings::select_length(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-length
pub(crate) fn set_length(this: &DomNode, cx: &BrandedCallContext<'_>, value: u32) -> WebIdlResult<()> {
    dom_bindings::set_select_length(cx, this.cell(), value).map_err(options_exception)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-select-showpicker
pub(crate) fn show_picker(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    dom_bindings::select_show_picker(cx, this.cell())
        .map_err(|exception| dom_exception(exception.name, exception.message))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-item
pub(crate) fn item(this: &DomNode, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::select_item(cx, this.cell(), index) }.map(node_of))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-nameditem
pub(crate) fn named_item(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    name: Utf16String,
) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::select_named_item(cx, this.cell(), &name) }.map(node_of))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-add
pub(crate) fn add(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    element: CppInterface,
    before: Option<HTMLElementOrLong>,
) -> WebIdlResult<()> {
    // Similarly, the add(element, before) method must act like its namesake method on that same options collection.
    add_to_options(this.cell(), cx, &element, before.as_ref(), true)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-remove
pub(crate) fn remove(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // The remove() method must act like its namesake method on that same options collection when it has arguments, and
    // like its namesake method on the ChildNode interface implemented by the HTMLSelectElement ancestor interface Element
    // when it has no arguments.
    crate::dom::node::remove(this, cx)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-remove
pub(crate) fn remove_option(this: &DomNode, cx: &BrandedCallContext<'_>, index: i32) -> WebIdlResult<()> {
    dom_bindings::select_options_remove(cx, this.cell(), index);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedoptions
pub(crate) fn selected_options(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The selectedOptions IDL attribute must return an HTMLCollection rooted at the select node, whose filter matches
    // the elements in the list of options that have their selectedness set to true.
    Ok(kept_collection(this, cx, CollectionFilter::SelectedOptions))
}
