/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Creating the objects that represent the collections of the DOM, https://dom.spec.whatwg.org/#old-style-collections

use core::ffi::c_void;
use core::ops::Range;
use core::ptr::NonNull;

use ak::Utf16FlyString;
use libjs_rust::api::{DeferGc, Gc, MarkedVec, Object, Value, Vm, is_host_instance_of};
use libweb_rust::dom::bindings::{
    self as dom_bindings, COLLECTION_OF_NODES, Collection, CollectionFilter, CollectionNames, CollectionRecipe,
    CollectionScope,
};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Interface, allocate, cell_into_abi, implementation_of, is_exact_wrapper};
use crate::bindings::world::on_main_thread;
use crate::dom::html_collection::HTMLCollection;
use crate::dom::node_list::NodeList;
use crate::html::html_form_controls_collection::HTMLFormControlsCollection;
use crate::html::html_options_collection::HTMLOptionsCollection;

/// The nodes that the collection represents, in order.
pub(crate) fn nodes_of<'v>(vm: &'v Vm, collection: &Collection) -> MarkedVec<'v, DomNode> {
    let cx = on_main_thread(vm);
    let nodes = MarkedVec::new(vm);
    for index in 0..dom_bindings::collection_length(cx, collection) {
        let node = dom_bindings::collection_item(cx, collection, index);
        nodes.push(DomNode::from(node.expect("the collection has the index")));
    }
    nodes
}

/// The first of the indices at which the NodeList or HTMLCollection that `wrapper` wraps has the node, or -1 if there
/// is none. `None` for other objects, and for a collection that does not reach the end of the indices.
pub(crate) fn index_of_node_in_collection(
    vm: &Vm,
    wrapper: Gc<Object>,
    node: DomNode,
    indices: Range<u32>,
) -> Option<Value> {
    // NB: Other objects with indexed properties, like a select element, may hold no Rust implementation.
    let node_list = is_exact_wrapper::<NodeList>(wrapper).then(|| implementation_of::<NodeList>(wrapper));
    let html_collection =
        is_exact_wrapper::<HTMLCollection>(wrapper).then(|| implementation_of::<HTMLCollection>(wrapper));
    let collection = match (&node_list, &html_collection) {
        (Some(list), _) => list.collection(),
        (_, Some(collection)) => collection.collection(),
        _ => return None,
    };
    let cx = on_main_thread(vm);
    if dom_bindings::collection_length(cx, collection) < indices.end {
        return None;
    }
    let index = dom_bindings::collection_index_of(cx, collection, node.cell(), indices);
    Some(index.map_or(Value::from_i32(-1), |index| Value::from_f64(f64::from(index))))
}

/// Whether the object is a platform object that implements NodeList.
pub(crate) fn is_node_list(object: Gc<Object>) -> bool {
    is_host_instance_of(&object, NodeList::wrapper_class())
}

/// Whether the object is a platform object that implements HTMLCollection.
pub(crate) fn is_html_collection(object: Gc<Object>) -> bool {
    is_host_instance_of(&object, HTMLCollection::wrapper_class())
}

/// A new collection rooted at `root`, made with `recipe`, as an object of the interface that the filter's collections
/// have.
///
/// # Safety
///
/// The root must be live, and this must run on the main thread.
pub(crate) unsafe fn new_collection(root: &NodeCell, recipe: CollectionRecipe) -> NonNull<c_void> {
    // SAFETY: The caller passes a live node.
    let vm = unsafe { vm_of_cell(core::ptr::from_ref(root).cast()) };
    let CollectionRecipe {
        scope,
        filter,
        flags,
        names,
    } = recipe;
    // SAFETY: The root is live, and this runs on the main thread.
    let collection = |_: &DeferGc<'_>| unsafe { Collection::new(root, scope, filter, flags, names) };

    let cell = if flags & COLLECTION_OF_NODES != 0 {
        cell_into_abi(allocate(vm, |defer_gc| NodeList::new(collection(defer_gc))))
    } else {
        match filter {
            CollectionFilter::SelectOptions => cell_into_abi(allocate(vm, |defer_gc| {
                HTMLOptionsCollection::new(collection(defer_gc))
            })),
            CollectionFilter::FormControls => cell_into_abi(allocate(vm, |defer_gc| {
                HTMLFormControlsCollection::new(collection(defer_gc))
            })),
            _ => cell_into_abi(allocate(vm, |defer_gc| HTMLCollection::new(collection(defer_gc)))),
        }
    };
    NonNull::new(cell).expect("the heap allocates the collection")
}

/// A new collection rooted at `root`, as an object of the interface that the filter's collections have.
///
/// # Safety
///
/// The root must be live, `name` must be 0 or the raw word of a live fly string, and this must run on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_dom_create_collection(
    root: &NodeCell,
    scope: CollectionScope,
    filter: CollectionFilter,
    flags: u8,
    name: usize,
) -> *mut c_void {
    let names = CollectionNames {
        // SAFETY: The caller passes 0 or the raw word of a live fly string.
        name: (name != 0).then(|| unsafe { Utf16FlyString::from_raw_borrowed(name) }),
        ..CollectionNames::default()
    };
    let recipe = CollectionRecipe {
        scope,
        filter,
        flags,
        names,
    };
    // SAFETY: Guaranteed by the caller.
    unsafe { new_collection(root, recipe) }.as_ptr()
}
