/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLTableSectionElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/tables.html#htmltablesectionelement

use libweb_rust::dom::bindings::{self as dom_bindings, CollectionFilter, RowsOf};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, kept_collection};
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::dom::html_collection::HTMLCollection;
use crate::html::html_table_element::{node_or_exception, table_exception};

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tbody-rows
pub(crate) fn rows(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The rows attribute must return an HTMLCollection rooted at this element, whose filter matches only tr elements
    // that are children of this element.
    Ok(kept_collection(this, cx, CollectionFilter::RowElements))
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tbody-insertrow
pub(crate) fn insert_row(this: &DomNode, cx: &BrandedCallContext<'_>, index: i32) -> WebIdlResult<DomNode> {
    // SAFETY: The node is wrapped before anything calls into C++.
    node_or_exception(unsafe { dom_bindings::insert_row(cx, this.cell(), RowsOf::Section, index) })
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tbody-deleterow
pub(crate) fn delete_row(this: &DomNode, cx: &BrandedCallContext<'_>, index: i32) -> WebIdlResult<()> {
    dom_bindings::delete_row(cx, this.cell(), RowsOf::Section, index).map_err(table_exception)
}
