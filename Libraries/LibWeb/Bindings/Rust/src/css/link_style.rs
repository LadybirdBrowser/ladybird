/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! LinkStyle, https://drafts.csswg.org/cssom/#the-linkstyle-interface, and the disabled attribute of the style
//! elements, whose associated CSS style sheets C++ keeps.

use core::ffi::c_void;

use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::html::link::associated_css_style_sheet;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::css::css_style_sheet::CSSStyleSheet;

/// The steps that web_link_style_steps() runs, as StyleElementBase.cpp numbers them.
#[derive(Clone, Copy)]
#[repr(u8)]
enum LinkStyleSteps {
    Sheet = 0,
    SheetDisabled = 1,
    SetSheetDisabled = 2,
}

unsafe extern "C" {
    fn web_link_style_steps(node: *mut c_void, steps: LinkStyleSteps, value: bool) -> usize;
    fn web_css_sheet_state_cssom_sheet(companion: *const c_void) -> *mut c_void;
}

fn steps(this: &DomNode, steps: LinkStyleSteps, value: bool) -> usize {
    // SAFETY: The node is a live element that includes LinkStyle.
    unsafe { web_link_style_steps(this.as_ptr(), steps, value) }
}

/// https://drafts.csswg.org/cssom/#dom-linkstyle-sheet
pub(crate) fn sheet(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<CSSStyleSheet>>> {
    // The sheet attribute must return the associated CSS style sheet for the node or null if there is no associated
    // CSS style sheet.
    let sheet = if dom_bindings::node_is_a(cx, this.cell(), NodeClassId::HTMLLinkElement) {
        let state = associated_css_style_sheet(cx, this.cell());
        if state.is_null() {
            0
        } else {
            // SAFETY: The link holds the state.
            unsafe { web_css_sheet_state_cssom_sheet(state) as usize }
        }
    } else {
        steps(this, LinkStyleSteps::Sheet, false)
    };
    // SAFETY: C++ returns a live CSSStyleSheet, which nothing collects before the stack-held reference is wrapped.
    Ok((sheet != 0).then(|| unsafe { cell_from_abi(sheet as *mut c_void) }))
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-style-disabled
pub(crate) fn disabled(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    match steps(this, LinkStyleSteps::SheetDisabled, false) {
        // 1. If this does not have an associated CSS style sheet, return false.
        0 => Ok(false),
        // 2. If this's associated CSS style sheet's disabled flag is set, return true.
        2 => Ok(true),
        // 3. Return false.
        _ => Ok(false),
    }
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-style-disabled
pub(crate) fn set_disabled(this: &DomNode, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    // NB: C++ runs both steps on the associated CSS style sheet that it keeps.
    // 1. If this does not have an associated CSS style sheet, return.
    // 2. If the given value is true, set this's associated CSS style sheet's disabled flag. Otherwise, unset this's
    //    associated CSS style sheet's disabled flag.
    steps(this, LinkStyleSteps::SetSheetDisabled, value);
    Ok(())
}
