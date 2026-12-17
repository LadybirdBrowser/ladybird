/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The element location strategies of WebDriver, https://w3c.github.io/webdriver/#element-retrieval

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Span;
use libjs_rust::api::{MarkedVec, Utf16View, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::dom::document_or_shadow_root::{elements_by_tag_name, query_selector_all_nodes};
use crate::html::html_element::get_the_text;
use crate::infra::json::utf16_string_of_utf8;
use crate::webdriver::bidi::{is_a, marked_values, wtf8_contains};
use crate::webdriver::json::{ErrorCode, ErrorSlot, web_webdriver_set_error};

unsafe extern "C" {
    /// Appends the element to the elements that the location strategy returns.
    fn web_webdriver_append_located_element(elements: *mut c_void, element: *mut c_void);
}

/// https://w3c.github.io/webdriver/#dfn-table-of-location-strategies
/// NB: WebDriver::LocationStrategy in Libraries/LibWeb/WebDriver/ElementLocationStrategies.h.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ passes the strategies")]
pub(crate) enum LocationStrategy {
    CssSelector,
    LinkText,
    PartialLinkText,
    TagName,
    XPath,
}

/// Appends the elements that the location strategy finds from the start node to the elements, or returns false and the
/// error in the slot.
#[unsafe(no_mangle)]
pub extern "C" fn web_webdriver_invoke_location_strategy(
    error: &ErrorSlot,
    strategy: LocationStrategy,
    start_node: &LentCppCell<cpp_class::Node>,
    selector: Span<'_, u8>,
    elements: *mut c_void,
) -> bool {
    let vm = start_node.vm();
    // SAFETY: The start node is live for the call.
    let start_node =
        unsafe { DomNode::from_ptr(NonNull::from(start_node).as_ptr().cast()) }.expect("C++ passes a node");
    let fail = |code, message: &str| {
        // SAFETY: The slot is live for the call.
        unsafe { web_webdriver_set_error(error, code, Span::new(message.as_bytes())) };
        false
    };
    let found = match strategy {
        // https://w3c.github.io/webdriver/#css-selectors
        LocationStrategy::CssSelector => {
            // 1. Let elements be the result of calling querySelectorAll() with start node as this and selector as the
            //    argument. If this causes an exception to be thrown, return error with error code invalid selector.
            // 2. Return success with data elements.
            let Some(found) = query_selector_all_nodes(vm, start_node, &utf16_string_of_utf8(selector)) else {
                return fail(ErrorCode::InvalidSelector, "querySelectorAll() failed");
            };
            found
        }
        // https://w3c.github.io/webdriver/#link-text
        // https://w3c.github.io/webdriver/#partial-link-text
        LocationStrategy::LinkText | LocationStrategy::PartialLinkText => {
            // 1. Let elements be the result of calling querySelectorAll() with start node as this and "a" as the
            //    argument. If this throws an exception, return error with error code unknown error.
            let Some(links) = query_selector_all_nodes(vm, start_node, &ak::Utf16String::from_utf8("a")) else {
                return fail(ErrorCode::UnknownError, "querySelectorAll() failed");
            };
            let selector = selector.as_slice();

            // 2. Let result be an empty NodeList.
            // 3. For each element in elements:
            let result = MarkedVec::new(vm);
            for element in marked_values(&links) {
                // 1. Let rendered text be the value that would be returned via a call to Get Element Text for element.
                let rendered_text = element_rendered_text(vm, element);

                // -> Link text:
                //    2. Let trimmed text be the result of removing all whitespace from the start and end of the string
                //       rendered text.
                //    3. If trimmed text equals selector, append element to result.
                // -> Partial link text:
                //    2. If rendered text contains selector, append element to result.
                let matches = if strategy == LocationStrategy::LinkText {
                    trim_whitespace(&rendered_text) == selector
                } else {
                    wtf8_contains(&rendered_text, selector)
                };
                if matches {
                    result.push(element);
                }
            }

            // 4. Return success with data result.
            result
        }
        // https://w3c.github.io/webdriver/#tag-name
        // To find a web element with the Tag Name strategy return success with data set to the result of calling
        // getElementsByTagName() with start node as this and selector as the argument.
        LocationStrategy::TagName => elements_by_tag_name(vm, start_node, &utf16_string_of_utf8(selector)),
        // https://w3c.github.io/webdriver/#xpath
        LocationStrategy::XPath => {
            return fail(
                ErrorCode::UnsupportedOperation,
                "Not implemented: locate element by XPath",
            );
        }
    };
    for element in marked_values(&found) {
        // SAFETY: The marked list keeps the element alive, and C++ passes the list it roots the elements in.
        unsafe { web_webdriver_append_located_element(elements, element.as_ptr()) };
    }
    true
}

/// https://w3c.github.io/webdriver/#dfn-bot-dom-getvisibletext
fn element_rendered_text(vm: &Vm, node: DomNode) -> Vec<u8> {
    // FIXME: The spec does not define how to get the element's rendered text, other than to do exactly as Selenium
    //        does. This implementation is not sufficient, as we must also at least consider the shadow DOM.
    let text = if is_a(node, NodeClassId::HTMLElement) {
        let Ok(text) = get_the_text(&node) else {
            unreachable!("getting the text of an element does not throw");
        };
        text
    } else {
        dom_bindings::text_content(on_main_thread(vm), node.cell()).unwrap_or_default()
    };
    Utf16View::of_string(&text).to_wtf8()
}

/// Mirrors AK::String::trim_whitespace: removes the code points with the White_Space property from both ends, which
/// keeps any lone surrogate.
fn trim_whitespace(text: &[u8]) -> &[u8] {
    let leading = text
        .utf8_chunks()
        .next()
        .map_or(0, |chunk| chunk.valid().len() - chunk.valid().trim_start().len());
    let trailing = text
        .utf8_chunks()
        .last()
        .filter(|chunk| chunk.invalid().is_empty())
        .map_or(0, |chunk| chunk.valid().len() - chunk.valid().trim_end().len());
    text.get(leading..text.len() - trailing).unwrap_or_default()
}
