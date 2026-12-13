/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of the HTMLOrSVGOrMathMLElement and ElementCSSInlineStyle mixins that are implemented in Rust, which
//! HTMLElement, SVGElement and MathMLElement include, https://html.spec.whatwg.org/multipage/dom.html#htmlorsvgelement

use core::ffi::c_void;

use ak::Utf16String;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Interface, Ref, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::css::css_style_properties::CSSStyleProperties;
use crate::css::style_property_map::StylePropertyMap;
use crate::dom::element::CppElement;
use crate::html::dom_string_map::DOMStringMap;
use crate::html::html_element::FocusOptions;

/// The objects of an HTML, SVG or MathML element that web_html_or_svg_element_object() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum HTMLOrSVGObject {
    Dataset = 0,
    Style = 1,
    AttributeStyleMap = 2,
    OwnerSVGElement = 3,
    ViewportElement = 4,
}

/// The focus steps of an HTML, SVG or MathML element that web_html_or_svg_element_focus() runs.
#[derive(Clone, Copy)]
#[repr(u8)]
enum FocusSteps {
    Focus = 0,
    Blur = 1,
}

unsafe extern "C" {
    fn web_html_or_svg_element_object(element: *mut c_void, which: HTMLOrSVGObject) -> *mut c_void;
    fn web_html_or_svg_element_nonce(element: *mut c_void) -> usize;
    fn web_html_or_svg_element_set_nonce(element: *mut c_void, nonce: usize);
    fn web_dom_element_tab_index(element: *mut c_void) -> i32;
    fn web_dom_element_set_tab_index(element: *mut c_void, tab_index: i32);
    fn web_html_or_svg_element_focus(
        element: *mut c_void,
        steps: FocusSteps,
        prevent_scroll: bool,
        has_focus_visible: bool,
        focus_visible: bool,
    );
}

/// The object of the element, as the start of its cell, which is null where the element has none.
pub(crate) fn html_or_svg_element_object(this: &DomNode, which: HTMLOrSVGObject) -> *mut c_void {
    // SAFETY: The node is a live HTML, SVG or MathML element, or an SVG element for the members of SVGElement.
    unsafe { web_html_or_svg_element_object(this.as_ptr(), which) }
}

/// The object of the element, which is the cell of an interface implemented in Rust.
pub(crate) fn html_or_svg_element_interface<T: Interface>(this: &DomNode, which: HTMLOrSVGObject) -> Ref<T> {
    // SAFETY: LibWeb returns the live cell of the interface that the IDL names.
    unsafe { cell_from_abi(html_or_svg_element_object(this, which)) }
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-dataset
pub(crate) fn dataset(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMStringMap>> {
    Ok(html_or_svg_element_interface(this, HTMLOrSVGObject::Dataset))
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
pub(crate) fn nonce(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live HTML, SVG or MathML element, and LibWeb returns an owned string.
    Ok(unsafe { Utf16String::from_raw_owned(web_html_or_svg_element_nonce(this.as_ptr())) })
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cryptographicnonce
pub(crate) fn nonce_of_element(element: &CppElement) -> Utf16String {
    // SAFETY: The element is a live HTML element, and LibWeb returns an owned string.
    unsafe { Utf16String::from_raw_owned(web_html_or_svg_element_nonce(element.as_ptr())) }
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
pub(crate) fn set_nonce(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live HTML, SVG or MathML element, and the string is lent for the call.
    unsafe { web_html_or_svg_element_set_nonce(this.as_ptr(), value.raw_identity()) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-tabindex
pub(crate) fn tab_index(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    // SAFETY: The node is a live element.
    Ok(unsafe { web_dom_element_tab_index(this.as_ptr()) })
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-tabindex
pub(crate) fn set_tab_index(this: &DomNode, _: &BrandedCallContext<'_>, value: i32) -> WebIdlResult<()> {
    // SAFETY: The node is a live element.
    unsafe { web_dom_element_set_tab_index(this.as_ptr(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-focus
pub(crate) fn focus(this: &DomNode, _: &BrandedCallContext<'_>, options: FocusOptions) -> WebIdlResult<()> {
    // SAFETY: The node is a live HTML, SVG or MathML element.
    unsafe {
        web_html_or_svg_element_focus(
            this.as_ptr(),
            FocusSteps::Focus,
            options.prevent_scroll,
            options.focus_visible.is_some(),
            options.focus_visible.unwrap_or_default(),
        );
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-blur
pub(crate) fn blur(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live HTML, SVG or MathML element.
    unsafe { web_html_or_svg_element_focus(this.as_ptr(), FocusSteps::Blur, false, false, false) };
    Ok(())
}

/// https://drafts.csswg.org/cssom/#dom-elementcssinlinestyle-style
pub(crate) fn style(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<CSSStyleProperties>> {
    Ok(html_or_svg_element_interface(this, HTMLOrSVGObject::Style))
}

/// https://drafts.css-houdini.org/css-typed-om-1/#dom-elementcssinlinestyle-attributestylemap
pub(crate) fn attribute_style_map(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<StylePropertyMap>> {
    Ok(html_or_svg_element_interface(this, HTMLOrSVGObject::AttributeStyleMap))
}
