/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLTableElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/tables.html#htmltableelement

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, CollectionFilter, RowsOf, TableChild, TableException};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, kept_collection, validity_exception};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::node::node_of;

/// The exception that a member of a table, table section or tr element throws.
pub(crate) fn table_exception(exception: TableException) -> Exception {
    match exception {
        TableException::IndexSizeError(message) => Exception::index_size_error(Utf16String::from_utf8(message)),
        TableException::HierarchyRequestError(message) => {
            Exception::Dom("HierarchyRequestError", Utf16String::from_utf8(message))
        }
        TableException::PreInsert(validity) => validity_exception(validity),
    }
}

/// The node that a member returns, or the exception it throws.
pub(crate) fn node_or_exception(result: Result<&NodeCell, TableException>) -> WebIdlResult<DomNode> {
    result.map(node_of).map_err(table_exception)
}

fn child(this: &DomNode, child: TableChild) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live table element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::table_child(this.cell(), child) }.map(node_of))
}

fn set_child(this: &DomNode, child: TableChild, value: Option<DomNode>) -> WebIdlResult<()> {
    // SAFETY: The nodes are live, the value an element of the interface of the attribute, and the bindings run on the
    //         main thread.
    unsafe { dom_bindings::set_table_child(this.cell(), child, value.as_ref().map(DomNode::cell)) }
        .map_err(table_exception)
}

fn create_child(this: &DomNode, child: TableChild) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live table element, and the bindings run on the main thread.
    node_or_exception(unsafe { dom_bindings::create_table_child(this.cell(), child) })
}

fn delete_child(this: &DomNode, child: TableChild) -> WebIdlResult<()> {
    // SAFETY: The node is a live table element, and the bindings run on the main thread.
    unsafe { dom_bindings::delete_table_child(this.cell(), child) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-caption
pub(crate) fn caption(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    child(this, TableChild::Caption)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-caption
pub(crate) fn set_caption(this: &DomNode, _: &BrandedCallContext<'_>, value: Option<DomNode>) -> WebIdlResult<()> {
    set_child(this, TableChild::Caption, value)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createcaption
pub(crate) fn create_caption(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    create_child(this, TableChild::Caption)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletecaption
pub(crate) fn delete_caption(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    delete_child(this, TableChild::Caption)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-thead
pub(crate) fn t_head(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    child(this, TableChild::THead)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-thead
pub(crate) fn set_t_head(this: &DomNode, _: &BrandedCallContext<'_>, value: Option<DomNode>) -> WebIdlResult<()> {
    set_child(this, TableChild::THead, value)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createthead
pub(crate) fn create_t_head(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    create_child(this, TableChild::THead)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletethead
pub(crate) fn delete_t_head(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    delete_child(this, TableChild::THead)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-tfoot
pub(crate) fn t_foot(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    child(this, TableChild::TFoot)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-tfoot
pub(crate) fn set_t_foot(this: &DomNode, _: &BrandedCallContext<'_>, value: Option<DomNode>) -> WebIdlResult<()> {
    set_child(this, TableChild::TFoot, value)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createtfoot
pub(crate) fn create_t_foot(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    create_child(this, TableChild::TFoot)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletetfoot
pub(crate) fn delete_t_foot(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    delete_child(this, TableChild::TFoot)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-tbodies
pub(crate) fn t_bodies(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // The tBodies getter steps are to return an HTMLCollection rooted at this, whose filter matches only tbody elements
    // that are children of this.
    Ok(kept_collection(this, cx, CollectionFilter::TBodyElements))
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createtbody
pub(crate) fn create_t_body(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live table element, and the bindings run on the main thread.
    node_or_exception(unsafe { dom_bindings::create_t_body(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-rows
pub(crate) fn rows(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    Ok(kept_collection(this, cx, CollectionFilter::TableRows))
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-insertrow
pub(crate) fn insert_row(this: &DomNode, _: &BrandedCallContext<'_>, index: i32) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live table element, and the bindings run on the main thread.
    node_or_exception(unsafe { dom_bindings::insert_row(this.cell(), RowsOf::Table, index) })
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deleterow
pub(crate) fn delete_row(this: &DomNode, _: &BrandedCallContext<'_>, index: i32) -> WebIdlResult<()> {
    // SAFETY: The node is a live table element, and the bindings run on the main thread.
    unsafe { dom_bindings::delete_row(this.cell(), RowsOf::Table, index) }.map_err(table_exception)
}
