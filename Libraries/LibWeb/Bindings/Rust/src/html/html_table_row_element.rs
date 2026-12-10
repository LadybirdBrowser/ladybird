/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLTableRowElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/tables.html#htmltablerowelement

use libweb_rust::dom::bindings::{self as dom_bindings, CollectionFilter, TableIndex};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, kept_collection};
use crate::bindings::world::BrandedCallContext;
use crate::html::html_table_element::{node_or_exception, table_exception};

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-rowindex
pub(crate) fn row_index(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    // SAFETY: The node is a live tr element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::table_index(this.cell(), TableIndex::RowIndex) })
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-sectionrowindex
pub(crate) fn section_row_index(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    // SAFETY: The node is a live tr element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::table_index(this.cell(), TableIndex::SectionRowIndex) })
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-cells
pub(crate) fn cells(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // The cells attribute must return an HTMLCollection rooted at this tr element, whose filter matches only td and th
    // elements that are children of the tr element.
    Ok(kept_collection(this, cx, CollectionFilter::CellElements))
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-insertcell
pub(crate) fn insert_cell(this: &DomNode, _: &BrandedCallContext<'_>, index: i32) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live tr element, and the bindings run on the main thread.
    node_or_exception(unsafe { dom_bindings::insert_cell(this.cell(), index) })
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-deletecell
pub(crate) fn delete_cell(this: &DomNode, _: &BrandedCallContext<'_>, index: i32) -> WebIdlResult<()> {
    // SAFETY: The node is a live tr element, and the bindings run on the main thread.
    unsafe { dom_bindings::delete_cell(this.cell(), index) }.map_err(table_exception)
}
