/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! StyleSheetList, https://drafts.csswg.org/cssom/#the-stylesheetlist-interface

use core::ffi::c_void;

use libjs_rust::api::Trace;

use super::css_style_sheet::CSSStyleSheet;
use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Ref, Wrappable, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use libweb_rust::dom::bindings::OnMainThreadByContract;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::scope_sheets;

unsafe extern "C" {
    /// The CSS::CSSStyleSheet of the CSS::StyleSheetState, which it makes the first time.
    fn web_css_sheet_state_cssom_sheet(companion: *const c_void) -> *mut c_void;
}

#[derive(Trace)]
pub(crate) struct StyleSheetList {
    /// The cell of the Document or ShadowRoot.
    node: CppCell,
}

impl Wrappable for StyleSheetList {}

impl StyleSheetList {
    pub(crate) fn new(node: CppCell) -> Self {
        Self { node }
    }

    fn node(&self) -> &NodeCell {
        // SAFETY: The list holds its Document or ShadowRoot.
        unsafe { &*self.node.as_ptr().cast::<NodeCell>() }
    }

    // https://drafts.csswg.org/cssom/#dom-stylesheetlist-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // SAFETY: The bindings run on the main thread.
        let cx = unsafe { OnMainThreadByContract::new() };
        Ok(scope_sheets::list_length(cx, self.node()) as u32)
    }

    // https://drafts.csswg.org/cssom/#dom-stylesheetlist-item
    pub(crate) fn item(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<Ref<CSSStyleSheet>>> {
        // SAFETY: The bindings run on the main thread.
        let cx = unsafe { OnMainThreadByContract::new() };
        let sheet = scope_sheets::list_sheet_at(cx, self.node(), index as usize);
        if sheet.is_null() {
            return Ok(None);
        }
        // SAFETY: A sheet of the list has a live state, whose CSSStyleSheet LibWeb returns.
        Ok(Some(unsafe { cell_from_abi(web_css_sheet_state_cssom_sheet(sheet)) }))
    }
}
