/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! StyleSheetList, https://drafts.csswg.org/cssom/#the-stylesheetlist-interface

use libjs_rust::api::Trace;

use super::css_style_sheet::CSSStyleSheet;
use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Ref, Wrappable};
use crate::bindings::world::BrandedCallContext;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::scope_sheets;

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
    pub(crate) fn length(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(scope_sheets::list_length(cx, self.node()) as u32)
    }

    // https://drafts.csswg.org/cssom/#dom-stylesheetlist-item
    pub(crate) fn item(&self, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<Ref<CSSStyleSheet>>> {
        Ok(scope_sheets::with_list_sheet_at(
            cx,
            self.node(),
            index as usize,
            |sheet| CSSStyleSheet::of_native(cx.vm(), sheet),
        ))
    }
}
