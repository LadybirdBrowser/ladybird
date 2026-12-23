/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of the HTMLOrSVGOrMathMLElement and ElementCSSInlineStyle mixins that are implemented in Rust, which
//! HTMLElement, SVGElement and MathMLElement include, https://html.spec.whatwg.org/multipage/dom.html#htmlorsvgelement

use core::ffi::c_void;

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, KeptObject};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, kept_object};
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
    Style = 0,
    AttributeStyleMap = 1,
}

unsafe extern "C" {
    fn web_html_or_svg_element_object(element: *mut c_void, which: HTMLOrSVGObject) -> *mut c_void;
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
pub(crate) fn dataset(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMStringMap>> {
    Ok(kept_object(this, cx, KeptObject::Dataset, |vm| {
        // SAFETY: The node is a live element.
        DOMStringMap::create(vm, unsafe { CppElement::from_raw(this.as_ptr()) })
    }))
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
pub(crate) fn nonce(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::nonce(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cryptographicnonce
pub(crate) fn nonce_of_element(element: &CppElement) -> Utf16String {
    dom_bindings::nonce(element.on_main_thread(), element.cell())
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
pub(crate) fn set_nonce(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    dom_bindings::set_nonce(cx, this.cell(), value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-tabindex
pub(crate) fn tab_index(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    Ok(dom_bindings::tab_index(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-tabindex
pub(crate) fn set_tab_index(this: &DomNode, cx: &BrandedCallContext<'_>, value: i32) -> WebIdlResult<()> {
    dom_bindings::set_tab_index(cx, this.cell(), value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-focus
pub(crate) fn focus(this: &DomNode, cx: &BrandedCallContext<'_>, options: FocusOptions) -> WebIdlResult<()> {
    dom_bindings::focus(cx, this.cell(), options.prevent_scroll, options.focus_visible);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-blur
pub(crate) fn blur(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    dom_bindings::blur(cx, this.cell());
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
