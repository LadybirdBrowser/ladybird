/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! LinkStyle, https://drafts.csswg.org/cssom/#the-linkstyle-interface, and the disabled attribute of the style
//! elements.

use core::ffi::c_void;

use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::html::link;
use libweb_rust::html::style_element;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::css::css_style_sheet::CSSStyleSheet;

unsafe extern "C" {
    fn web_css_sheet_state_cssom_sheet(companion: *const c_void) -> *mut c_void;
}

/// https://drafts.csswg.org/cssom/#dom-linkstyle-sheet
pub(crate) fn sheet(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<CSSStyleSheet>>> {
    // The sheet attribute must return the associated CSS style sheet for the node or null if there is no associated
    // CSS style sheet.
    let state = if dom_bindings::node_is_a(cx, this.cell(), NodeClassId::HTMLLinkElement) {
        link::associated_css_style_sheet(cx, this.cell())
    } else {
        style_element::associated_css_style_sheet(cx, this.cell())
    };
    if state.is_null() {
        return Ok(None);
    }
    // SAFETY: The element holds the state, and C++ returns its live CSSStyleSheet, which nothing collects before the
    //         stack-held reference is wrapped.
    Ok(Some(unsafe { cell_from_abi(web_css_sheet_state_cssom_sheet(state)) }))
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-style-disabled
pub(crate) fn disabled(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(style_element::disabled(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-style-disabled
pub(crate) fn set_disabled(this: &DomNode, cx: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    style_element::set_disabled(cx, this.cell(), value);
    Ok(())
}
