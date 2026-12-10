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
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::dom::node::node_of;

pub(crate) use super::form_associated_element::{
    check_validity, form, report_validity, set_custom_validity, validation_message, validity, will_validate,
};

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-size
pub(crate) fn size(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::select_size(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-size
pub(crate) fn set_size(this: &DomNode, _: &BrandedCallContext<'_>, value: u32) -> WebIdlResult<()> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_select_size(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-type
pub(crate) fn r#type(this: &DomNode, _: &CallContext) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::select_type(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
pub(crate) fn selected_index(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::select_selected_index(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
pub(crate) fn set_selected_index(this: &DomNode, _: &BrandedCallContext<'_>, value: i32) -> WebIdlResult<()> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_select_selected_index(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-value
pub(crate) fn value(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::select_value(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-value
pub(crate) fn set_value(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_select_value(this.cell(), &value) };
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
    // SAFETY: The nodes are live, the select a select element and the element an option or optgroup element, and the
    //         bindings run on the main thread.
    unsafe { dom_bindings::select_options_add(select, element.cell(), before, of_select) }.map_err(options_exception)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-options
pub(crate) fn options(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // NB: The collection is an HTMLOptionsCollection, which C++ allocates for the SelectOptions filter.
    Ok(kept_collection(this, cx, CollectionFilter::SelectOptions))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-length
pub(crate) fn length(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::select_length(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-length
pub(crate) fn set_length(this: &DomNode, _: &BrandedCallContext<'_>, value: u32) -> WebIdlResult<()> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_select_length(this.cell(), value) }.map_err(options_exception)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-select-showpicker
pub(crate) fn show_picker(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    unsafe { dom_bindings::select_show_picker(this.cell()) }
        .map_err(|exception| dom_exception(exception.name, exception.message))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-item
pub(crate) fn item(this: &DomNode, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::select_item(this.cell(), index) }.map(node_of))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-nameditem
pub(crate) fn named_item(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    name: Utf16String,
) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::select_named_item(this.cell(), &name) }.map(node_of))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-add
pub(crate) fn add(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    element: CppInterface,
    before: Option<HTMLElementOrLong>,
) -> WebIdlResult<()> {
    // Similarly, the add(element, before) method must act like its namesake method on that same options collection.
    add_to_options(this.cell(), &element, before.as_ref(), true)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-remove
pub(crate) fn remove(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // The remove() method must act like its namesake method on that same options collection when it has arguments, and
    // like its namesake method on the ChildNode interface implemented by the HTMLSelectElement ancestor interface Element
    // when it has no arguments.
    crate::dom::node::remove(this, cx)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-remove
pub(crate) fn remove_option(this: &DomNode, _: &BrandedCallContext<'_>, index: i32) -> WebIdlResult<()> {
    // SAFETY: The node is a live select element, and the bindings run on the main thread.
    unsafe { dom_bindings::select_options_remove(this.cell(), index) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedoptions
pub(crate) fn selected_options(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // The selectedOptions IDL attribute must return an HTMLCollection rooted at the select node, whose filter matches
    // the elements in the list of options that have their selectedness set to true.
    Ok(kept_collection(this, cx, CollectionFilter::SelectedOptions))
}
