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

use crate::bindings::dom_node::{DomNode, kept_collection, validity_exception};
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::html_collection::HTMLCollection;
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

fn child(this: &DomNode, cx: &BrandedCallContext<'_>, child: TableChild) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::table_child(cx, this.cell(), child) }.map(node_of))
}

fn set_child(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    child: TableChild,
    value: Option<DomNode>,
) -> WebIdlResult<()> {
    dom_bindings::set_table_child(cx, this.cell(), child, value.as_ref().map(DomNode::cell)).map_err(table_exception)
}

fn create_child(this: &DomNode, cx: &BrandedCallContext<'_>, child: TableChild) -> WebIdlResult<DomNode> {
    // SAFETY: The node is wrapped before anything calls into C++.
    node_or_exception(unsafe { dom_bindings::create_table_child(cx, this.cell(), child) })
}

fn delete_child(this: &DomNode, cx: &BrandedCallContext<'_>, child: TableChild) -> WebIdlResult<()> {
    dom_bindings::delete_table_child(cx, this.cell(), child);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-caption
pub(crate) fn caption(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    child(this, cx, TableChild::Caption)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-caption
pub(crate) fn set_caption(this: &DomNode, cx: &BrandedCallContext<'_>, value: Option<DomNode>) -> WebIdlResult<()> {
    set_child(this, cx, TableChild::Caption, value)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createcaption
pub(crate) fn create_caption(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    create_child(this, cx, TableChild::Caption)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletecaption
pub(crate) fn delete_caption(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    delete_child(this, cx, TableChild::Caption)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-thead
pub(crate) fn t_head(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    child(this, cx, TableChild::THead)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-thead
pub(crate) fn set_t_head(this: &DomNode, cx: &BrandedCallContext<'_>, value: Option<DomNode>) -> WebIdlResult<()> {
    set_child(this, cx, TableChild::THead, value)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createthead
pub(crate) fn create_t_head(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    create_child(this, cx, TableChild::THead)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletethead
pub(crate) fn delete_t_head(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    delete_child(this, cx, TableChild::THead)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-tfoot
pub(crate) fn t_foot(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    child(this, cx, TableChild::TFoot)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-tfoot
pub(crate) fn set_t_foot(this: &DomNode, cx: &BrandedCallContext<'_>, value: Option<DomNode>) -> WebIdlResult<()> {
    set_child(this, cx, TableChild::TFoot, value)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createtfoot
pub(crate) fn create_t_foot(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    create_child(this, cx, TableChild::TFoot)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletetfoot
pub(crate) fn delete_t_foot(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    delete_child(this, cx, TableChild::TFoot)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-tbodies
pub(crate) fn t_bodies(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The tBodies getter steps are to return an HTMLCollection rooted at this, whose filter matches only tbody elements
    // that are children of this.
    Ok(kept_collection(this, cx, CollectionFilter::TBodyElements))
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createtbody
pub(crate) fn create_t_body(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    // SAFETY: The node is wrapped before anything calls into C++.
    node_or_exception(unsafe { dom_bindings::create_t_body(cx, this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-rows
pub(crate) fn rows(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    Ok(kept_collection(this, cx, CollectionFilter::TableRows))
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-insertrow
pub(crate) fn insert_row(this: &DomNode, cx: &BrandedCallContext<'_>, index: i32) -> WebIdlResult<DomNode> {
    // SAFETY: The node is wrapped before anything calls into C++.
    node_or_exception(unsafe { dom_bindings::insert_row(cx, this.cell(), RowsOf::Table, index) })
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deleterow
pub(crate) fn delete_row(this: &DomNode, cx: &BrandedCallContext<'_>, index: i32) -> WebIdlResult<()> {
    dom_bindings::delete_row(cx, this.cell(), RowsOf::Table, index).map_err(table_exception)
}
