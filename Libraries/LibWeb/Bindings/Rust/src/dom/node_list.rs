/*
 * Copyright (c) 2021-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! NodeList, https://dom.spec.whatwg.org/#interface-nodelist

use core::ffi::c_void;

use ak::Span;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, COLLECTION_OFFSET, Collection, CollectionCore};
use libweb_rust::dom::direct_getters::{Field, FieldKind};
use libweb_rust::dom::node_ref::NodeRef;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::wrap_node;
use crate::bindings::interface::{Ref, Wrappable, Wrapped, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::dom::node::node_of;

// https://dom.spec.whatwg.org/#interface-nodelist
#[derive(Trace)]
#[repr(C)]
pub(crate) struct NodeList {
    collection: Collection,
}

const _: () = assert!(Wrapped::<NodeList>::IMPLEMENTATION_OFFSET_IN_CELL == COLLECTION_OFFSET);

impl Wrappable for NodeList {
    const OWNS_EXTERNAL_MEMORY: bool = true;
    // NB: Only a static list owns memory that counts, and that never changes.
    const RECORDS_EXTERNAL_MEMORY_SIZE: bool = true;

    fn external_memory_size(&self) -> usize {
        self.collection.external_memory_size()
    }
}

impl NodeList {
    pub(crate) const LENGTH_GETTER: Field = Field::new(
        CollectionCore::LENGTH_OFFSET - COLLECTION_OFFSET,
        FieldKind::IndexedLength,
    );

    pub(crate) fn new(collection: Collection) -> Self {
        Self { collection }
    }

    pub(crate) fn collection(&self) -> &Collection {
        &self.collection
    }

    // https://dom.spec.whatwg.org/#dom-nodelist-length
    pub(crate) fn length(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // The length attribute must return the number of nodes represented by the collection.
        Ok(dom_bindings::collection_length(cx, &self.collection))
    }

    // https://dom.spec.whatwg.org/#dom-nodelist-item
    pub(crate) fn item(&self, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<CppInterface>> {
        // The item(index) method must return the indexth node in the collection. If there is no indexth node in the
        // collection, then the method must return null.
        // SAFETY: The node is wrapped before anything calls into C++, and its wrapper is a wrapper of a Node.
        Ok(unsafe {
            dom_bindings::collection_item(cx, &self.collection, index)
                .map(|node| CppInterface::from_wrapper(wrap_node(cx, node_of(node))))
        })
    }
}

/// A new static NodeList of the nodes.
pub(crate) fn create_static_node_list(vm: &Vm, nodes: &[NodeRef]) -> Ref<NodeList> {
    // SAFETY: The nodes are live, and only the main thread has any.
    allocate(vm, |_| {
        NodeList::new(unsafe { Collection::new_static(nodes.iter().map(NodeRef::cell)) })
    })
}

/// create_static_node_list(), for C++.
///
/// # Safety
///
/// The nodes must be live, and this must run on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_dom_create_static_node_list(nodes: Span<'_, NodeRef>) -> *mut c_void {
    cell_into_abi(create_static_node_list(Vm::of_this_thread(), nodes.as_slice()))
}
