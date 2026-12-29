/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! StaticRange, https://dom.spec.whatwg.org/#interface-staticrange

use core::ffi::c_void;
use core::mem::offset_of;

use libjs_rust::api::{Trace, Vm, wrappable_of};
use libweb_rust::dom::bindings::{self as dom_bindings, OnMainThread, OnMainThreadByContract};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::range::{RangeCore, new_static_range_core};

use crate::bindings::Exception;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::dom::abstract_range::AbstractRange;

/// The dictionary StaticRangeInit of DOM/StaticRange.idl.
pub(crate) struct StaticRangeInit {
    pub(crate) start_container: CppInterface,
    pub(crate) start_offset: u32,
    pub(crate) end_container: CppInterface,
    pub(crate) end_offset: u32,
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
fn is_document_type_or_attr(node: &DomNode, cx: &BrandedCallContext<'_>) -> bool {
    let node_type = dom_bindings::node_type(cx, node.cell());
    node_type == DOCUMENT_TYPE_NODE || node_type == ATTRIBUTE_NODE
}

// https://dom.spec.whatwg.org/#staticrange
#[derive(Trace)]
#[repr(transparent)]
pub(crate) struct StaticRange {
    core: RangeCore,
}

impl Wrappable for StaticRange {}

const _: () = {
    use crate::bindings::interface::Wrapped;
    assert!(offset_of!(StaticRange, core) == 0);
    assert!(
        Wrapped::<StaticRange>::IMPLEMENTATION_OFFSET_IN_CELL
            == Wrapped::<AbstractRange>::IMPLEMENTATION_OFFSET_IN_CELL
    );
};

// SAFETY: Both implementations are transparent over a core that starts with RangeCore.
unsafe impl crate::bindings::interface::InlineParent<AbstractRange> for StaticRange {}

impl Inherits<AbstractRange> for StaticRange {
    #[inline(always)]
    fn parent(&self) -> &AbstractRange {
        AbstractRange::from_core(&self.core)
    }
}

impl StaticRange {
    pub(crate) fn create(vm: &Vm, cx: impl OnMainThread, start: (&NodeCell, u32), end: (&NodeCell, u32)) -> Ref<Self> {
        allocate(vm, |_| Self {
            core: new_static_range_core(cx, start, end),
        })
    }

    // https://dom.spec.whatwg.org/#dom-staticrange-staticrange
    pub(crate) fn construct(cx: &BrandedCallContext<'_>, init: StaticRangeInit) -> WebIdlResult<Ref<Self>> {
        let start_container = node_of(init.start_container);
        let end_container = node_of(init.end_container);

        // 1. If init["startContainer"] or init["endContainer"] is a DocumentType or Attr node, then throw an
        //    "InvalidNodeTypeError" DOMException.
        if is_document_type_or_attr(&start_container, cx) {
            return Err(Exception::dom(
                "InvalidNodeTypeError",
                "startContainer cannot be a DocumentType or Attribute node.",
            ));
        }
        if is_document_type_or_attr(&end_container, cx) {
            return Err(Exception::dom(
                "InvalidNodeTypeError",
                "endContainer cannot be a DocumentType or Attribute node.",
            ));
        }

        // 2. Set this’s start to (init["startContainer"], init["startOffset"]) and end to (init["endContainer"],
        //    init["endOffset"]).
        Ok(Self::create(
            cx.vm(),
            cx,
            (start_container.cell(), init.start_offset),
            (end_container.cell(), init.end_offset),
        ))
    }
}

/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_dom_static_range_create(
    start_container: &NodeCell,
    start_offset: u32,
    end_container: &NodeCell,
    end_offset: u32,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let (vm, cx) = unsafe {
        (
            vm_of_cell(core::ptr::from_ref(start_container).cast()),
            OnMainThreadByContract::new(),
        )
    };
    cell_into_abi(StaticRange::create(
        vm,
        cx,
        (start_container, start_offset),
        (end_container, end_offset),
    ))
}
