/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGGraphicsElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/types.html#InterfaceSVGGraphicsElement

use core::ffi::c_void;
use core::ptr::null_mut;

use ak::Utf16FlyString;

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, cell_from_abi, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::element::CppElement;
use crate::svg::svg_string_list::{SVGStringList, Separator};

/// The lists of SVGTests, as SVGGraphicsElement.h numbers them.
#[derive(Clone, Copy)]
#[repr(u8)]
enum SVGTestsList {
    RequiredExtensions = 0,
    SystemLanguage = 1,
}

unsafe extern "C" {
    fn web_svg_graphics_element_tests_list(
        element: *mut c_void,
        which: SVGTestsList,
        list_to_keep: *mut c_void,
    ) -> *mut c_void;
}

/// The list that reflects the content attribute of the element, whose strings are separated as `separator` says. The
/// element keeps the list, so it is the same object each time.
fn tests_list(
    this: &DomNode,
    cx: &CallContext,
    which: SVGTestsList,
    attribute: &str,
    separator: Separator,
) -> Ref<SVGStringList> {
    // SAFETY: The node is a live SVGGraphicsElement, which returns the live cell of the list that it keeps, or null.
    let list = unsafe { web_svg_graphics_element_tests_list(this.as_ptr(), which, null_mut()) };
    if !list.is_null() {
        // SAFETY: As above.
        return unsafe { cell_from_abi(list) };
    }
    // SAFETY: The node is a live element.
    let element = unsafe { CppElement::from_raw(this.as_ptr()) };
    let list = SVGStringList::create(cx.vm(), element, Utf16FlyString::from_utf8(attribute), separator);
    // SAFETY: The node is a live SVGGraphicsElement, which keeps the new list.
    unsafe { web_svg_graphics_element_tests_list(this.as_ptr(), which, cell_into_abi(list)) };
    list
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGTests__requiredExtensions
pub(crate) fn required_extensions(this: &DomNode, cx: &mut CallContext) -> WebIdlResult<Ref<SVGStringList>> {
    // The requiredExtensions IDL attribute reflects the ‘requiredExtensions’ content attribute.
    // NB: The attribute's value is a set of space-separated tokens.
    Ok(tests_list(
        this,
        cx,
        SVGTestsList::RequiredExtensions,
        "requiredExtensions",
        Separator::Whitespace,
    ))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGTests__systemLanguage
pub(crate) fn system_language(this: &DomNode, cx: &mut CallContext) -> WebIdlResult<Ref<SVGStringList>> {
    // The systemLanguage IDL attribute reflects the ‘systemLanguage’ content attribute.
    // NB: The attribute's value is a set of comma-separated tokens.
    Ok(tests_list(
        this,
        cx,
        SVGTestsList::SystemLanguage,
        "systemLanguage",
        Separator::Comma,
    ))
}
