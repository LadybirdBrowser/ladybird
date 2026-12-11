/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The constructor of StaticRange, https://dom.spec.whatwg.org/#interface-staticrange

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::wrappable_of;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::interface::ConstructedCppCell;
use crate::bindings::world::BrandedCallContext;

/// The dictionary StaticRangeInit of DOM/StaticRange.idl.
pub(crate) struct StaticRangeInit {
    pub(crate) start_container: CppInterface,
    pub(crate) start_offset: u32,
    pub(crate) end_container: CppInterface,
    pub(crate) end_offset: u32,
}

unsafe extern "C" {
    fn web_dom_static_range_create_for_constructor(
        start_container: *const NodeCell,
        start_offset: u32,
        end_container: *const NodeCell,
        end_offset: u32,
    ) -> *mut c_void;
}

/// A new StaticRange from (`start_container`, `start_offset`) to (`end_container`, `end_offset`).
pub(crate) fn create_static_range(
    start_container: &NodeCell,
    start_offset: u32,
    end_container: &NodeCell,
    end_offset: u32,
) -> NonNull<c_void> {
    // SAFETY: The nodes are live, and LibWeb makes a new live StaticRange with them.
    let range = unsafe {
        web_dom_static_range_create_for_constructor(start_container, start_offset, end_container, end_offset)
    };
    NonNull::new(range).expect("LibWeb creates the range")
}

/// https://dom.spec.whatwg.org/#dom-node-attribute_node
const ATTRIBUTE_NODE: u16 = 2;
/// https://dom.spec.whatwg.org/#dom-node-document_type_node
const DOCUMENT_TYPE_NODE: u16 = 10;

/// The node that the wrapper `node`, which the conversion to the dictionary checked, wraps.
fn node_of(node: CppInterface) -> DomNode {
    let node = wrappable_of(&node.wrapper()).expect("a wrapper of a Node wraps one");
    // SAFETY: The wrapper is a live wrapper of a node, which it keeps alive.
    unsafe { DomNode::from_ptr(node.as_ptr()) }.expect("a wrapper of a Node wraps one")
}

/// Whether `node` is a DocumentType or Attr node.
fn is_document_type_or_attr(node: &DomNode) -> bool {
    // SAFETY: The node is live, and the bindings run on the main thread.
    let node_type = unsafe { dom_bindings::node_type(node.cell()) };
    node_type == DOCUMENT_TYPE_NODE || node_type == ATTRIBUTE_NODE
}

/// https://dom.spec.whatwg.org/#dom-staticrange-staticrange
pub(crate) fn construct(_: &BrandedCallContext<'_>, init: StaticRangeInit) -> WebIdlResult<ConstructedCppCell> {
    let start_container = node_of(init.start_container);
    let end_container = node_of(init.end_container);

    // 1. If init["startContainer"] or init["endContainer"] is a DocumentType or Attr node, then throw an
    //    "InvalidNodeTypeError" DOMException.
    if is_document_type_or_attr(&start_container) {
        return Err(dom_exception(
            "InvalidNodeTypeError",
            "startContainer cannot be a DocumentType or Attribute node.",
        ));
    }
    if is_document_type_or_attr(&end_container) {
        return Err(dom_exception(
            "InvalidNodeTypeError",
            "endContainer cannot be a DocumentType or Attribute node.",
        ));
    }

    // 2. Set this’s start to (init["startContainer"], init["startOffset"]) and end to (init["endContainer"],
    //    init["endOffset"]).
    Ok(ConstructedCppCell(create_static_range(
        start_container.cell(),
        init.start_offset,
        end_container.cell(),
        init.end_offset,
    )))
}
