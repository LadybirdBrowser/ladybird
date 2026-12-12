/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The callback reactions of custom elements, https://html.spec.whatwg.org/multipage/custom-elements.html#callback-reaction,
//! as invoking the custom element reactions of an element queue runs them. libweb_rust has the queues and the reactions,
//! see Rust/src/html/custom_element_reactions.rs, and hands each callback reaction to one of the exports here, by the
//! kind of its arguments.

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::lent_string::{LentUtf16FlyString, LentUtf16String};
use crate::bindings::world::CallbackArguments;

/// The node that the cell, an element or a document, is, which converts to its wrapper in the wrapper world of the
/// callback.
fn node<Class>(cell: &LentCppCell<Class>) -> DomNode {
    // SAFETY: The cells lent as elements and documents are live nodes.
    unsafe { DomNode::from_ptr(NonNull::from(cell).as_ptr().cast()) }.expect("a lent cell is not null")
}

/// Invokes the callback function of a callback reaction of the element with the arguments, converted for the world of
/// the callback, and "report", and callback this value set to the element.
fn invoke_callback_reaction(
    element: &LentCppCell<cpp_class::Element>,
    callback: &LentCppCell<cpp_class::CallbackType>,
    arguments: impl CallbackArguments,
) {
    // SAFETY: The callback of a callback reaction is a live WebIDL::CallbackType of a callback function.
    let callback = unsafe { CallbackFunction::from_raw(NonNull::from(callback).as_ptr().cast::<c_void>()) };
    callback.invoke_and_report(element.vm(), node(element), arguments);
}

/// Invokes the callback of a callback reaction without arguments, or of the fallback steps of one with
/// connectedMoveCallback, of the element.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_invoke_custom_element_callback(
    element: &LentCppCell<cpp_class::Element>,
    callback: &LentCppCell<cpp_class::CallbackType>,
) {
    invoke_callback_reaction(element, callback, ());
}

/// Invokes the adoptedCallback of a callback reaction of the element, with « oldDocument, newDocument ».
#[unsafe(no_mangle)]
pub extern "C" fn web_html_invoke_custom_element_adopted_callback(
    element: &LentCppCell<cpp_class::Element>,
    callback: &LentCppCell<cpp_class::CallbackType>,
    old_document: &LentCppCell<cpp_class::Document>,
    new_document: &LentCppCell<cpp_class::Document>,
) {
    invoke_callback_reaction(element, callback, (node(old_document), node(new_document)));
}

/// Invokes the attributeChangedCallback of a callback reaction of the element, with « attribute's local name, oldValue,
/// newValue, attribute's namespace ».
#[unsafe(no_mangle)]
pub extern "C" fn web_html_invoke_custom_element_attribute_changed_callback(
    element: &LentCppCell<cpp_class::Element>,
    callback: &LentCppCell<cpp_class::CallbackType>,
    attribute_name: LentUtf16FlyString<'_>,
    old_value: Option<LentUtf16String<'_>>,
    new_value: Option<LentUtf16String<'_>>,
    namespace_: Option<LentUtf16FlyString<'_>>,
) {
    invoke_callback_reaction(
        element,
        callback,
        (
            attribute_name.to_utf16_fly_string(),
            old_value.map(|value| value.to_utf16_string()),
            new_value.map(|value| value.to_utf16_string()),
            namespace_.map(|namespace_| namespace_.to_utf16_fly_string()),
        ),
    );
}

/// Invokes the formAssociatedCallback of a callback reaction of the element, with « the associated form », or « null ».
#[unsafe(no_mangle)]
pub extern "C" fn web_html_invoke_custom_element_form_associated_callback(
    element: &LentCppCell<cpp_class::Element>,
    callback: &LentCppCell<cpp_class::CallbackType>,
    form: Option<&LentCppCell<cpp_class::Element>>,
) {
    invoke_callback_reaction(element, callback, (form.map(node),));
}

/// Invokes the formDisabledCallback of a callback reaction of the element, with « disabled ».
#[unsafe(no_mangle)]
pub extern "C" fn web_html_invoke_custom_element_form_disabled_callback(
    element: &LentCppCell<cpp_class::Element>,
    callback: &LentCppCell<cpp_class::CallbackType>,
    is_disabled: bool,
) {
    invoke_callback_reaction(element, callback, (is_disabled,));
}
