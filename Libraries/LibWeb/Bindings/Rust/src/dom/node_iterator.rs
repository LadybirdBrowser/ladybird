/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! NodeIterator, https://dom.spec.whatwg.org/#interface-nodeiterator, and what NodeIterator and TreeWalker share: their
//! filter, which an object holds, and calling it.
//!
//! The rest of the state of an iterator is a core that libweb_rust defines, see Rust/src/dom/traversal.rs, and which
//! the iterator holds. libweb_rust runs the traversals on it, and its root's node document holds the iterator weakly,
//! for the NodeIterator pre-remove steps, which update the core in place.

use core::cell::Cell;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Object, Trace};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::traversal::{
    self, Filter, NodeFilterCall, NodeIteratorCore, NodeIteratorDirection, TraversalError, TraverserCore,
};

use crate::bindings::callback::TypedCallbackInterface;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, wrap_node};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::realm_data::is_of_another_world;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

/// The node that the wrapper of a Node, which the bindings converted the value to, wraps.
pub(super) fn node_of_wrapper(node: CppInterface) -> DomNode {
    DomNode::of_wrapper(&node.wrapper(), NodeClassId::Node).expect("the bindings converted the value to a Node")
}

/// A callback interface value of NodeFilter, whose acceptNode() returns an unsigned short,
/// https://dom.spec.whatwg.org/#callbackdef-nodefilter
pub(crate) type NodeFilter = TypedCallbackInterface<u16>;

/// The wrapper of the node, which `_holder` keeps alive.
pub(super) fn node_to_js<T>(cx: &BrandedCallContext<'_>, _holder: &T, node: &NodeCell) -> CppInterface {
    // SAFETY: The holder keeps the node alive, and the wrapper is a wrapper of a Node.
    unsafe { CppInterface::from_wrapper(wrap_node(cx, DomNode::from_cell(node))) }
}

/// https://dom.spec.whatwg.org/#concept-traversal-filter
/// NB: Script of a wrapper world other than that of the filter gets null, as it must never get an object of another
///     world, which would give it the global of that world.
pub(super) fn filter_to_js(cx: &BrandedCallContext<'_>, filter: Option<&NodeFilter>) -> Option<Gc<Object>> {
    let filter = filter?.callback_object();
    if is_of_another_world(cx.vm(), cx.realm(), filter.shape().realm()) {
        return None;
    }
    Some(filter)
}

/// Runs `traversal` with the traverser's filter, `filter`, and returns the node that it returns, or throws what it
/// throws: an "InvalidStateError" DOMException with `active_error_message` if the traverser is active, or what the
/// filter throws.
pub(super) fn traverse_with_filter(
    cx: &BrandedCallContext<'_>,
    filter: Option<&NodeFilter>,
    active_error_message: &str,
    traversal: impl FnOnce(&mut Filter<'_>) -> Result<Option<NonNull<NodeCell>>, TraversalError>,
) -> WebIdlResult<Option<CppInterface>> {
    let thrown = Cell::new(None);
    let vm = cx.vm();
    let mut call_filter = filter.map(|filter| {
        let thrown = &thrown;
        move |node: &NodeCell| -> NodeFilterCall {
            // https://dom.spec.whatwg.org/#concept-node-filter
            // 6. Let result be the return value of call a user object’s operation with traverser’s filter,
            //    "acceptNode", and « node ».
            // NB: The node is wrapped in the associated realm of the filter.
            // SAFETY: The traverser passes a live node.
            let node = unsafe { DomNode::from_cell(node) };
            // NB: The filter converts the result to an unsigned short in its realm, before it leaves its world.
            let result = filter.call(vm, (node,));
            match result {
                // NB: The result is one of the NodeFilter constants, which C++ took as a u8.
                Ok(result) => NodeFilterCall {
                    result: result as u8,
                    threw: false,
                },
                Err(throw) => {
                    thrown.set(Some(throw));
                    NodeFilterCall { result: 0, threw: true }
                }
            }
        }
    });
    let mut traverser_filter: Filter<'_> = call_filter
        .as_mut()
        .map(|call_filter| call_filter as &mut dyn FnMut(&NodeCell) -> NodeFilterCall);
    let result = traversal(&mut traverser_filter);
    match result {
        Ok(node) => Ok(node.map(|node| {
            // SAFETY: The traverser keeps the node it returns alive, as its reference or its current, and the
            //         conservative scan keeps it alive here in any case.
            let node = unsafe { DomNode::from_cell(node.as_ref()) };
            // SAFETY: The wrapper is a wrapper of a Node.
            unsafe { CppInterface::from_wrapper(wrap_node(cx, node)) }
        })),
        Err(TraversalError::AlreadyActive) => Err(Exception::Dom(
            "InvalidStateError",
            Utf16String::from_utf8(active_error_message),
        )),
        Err(TraversalError::CallbackException) => Err(thrown
            .take()
            .expect("a traversal stops for a callback exception only once the filter threw")),
    }
}

// https://dom.spec.whatwg.org/#nodeiterator
#[derive(Trace)]
pub(crate) struct NodeIterator {
    // https://dom.spec.whatwg.org/#concept-traversal-root
    // https://dom.spec.whatwg.org/#concept-traversal-whattoshow
    // https://dom.spec.whatwg.org/#concept-traversal-active
    // https://dom.spec.whatwg.org/#nodeiterator-reference
    // https://dom.spec.whatwg.org/#nodeiterator-candidate-reference
    core: NodeIteratorCore,

    // https://dom.spec.whatwg.org/#concept-traversal-filter
    filter: Option<NodeFilter>,
}

impl Wrappable for NodeIterator {}

impl NodeIterator {
    // https://dom.spec.whatwg.org/#dom-document-createnodeiterator
    pub(crate) fn create(
        cx: &BrandedCallContext<'_>,
        root: DomNode,
        what_to_show: u32,
        filter: Option<NodeFilter>,
    ) -> Ref<Self> {
        // 1. Let iterator be a new NodeIterator object.
        // 2. Set iterator’s root and iterator’s reference to root.
        // 3. Set iterator’s pointer before reference to true.
        // 4. Set iterator’s whatToShow to whatToShow.
        // 5. Set iterator’s filter to filter.
        // SAFETY: The root is live, and the bindings run on the main thread.
        let core = unsafe { traversal::new_node_iterator_core(root.cell(), what_to_show) };
        let iterator = allocate(cx.vm(), |_| Self { core, filter });

        // NB: The iterator's root's node document holds it weakly, for the NodeIterator pre-remove steps.
        // SAFETY: The iterator is live, and holds the core.
        unsafe { traversal::register_node_iterator(iterator.as_non_null().cast(), &iterator.core) };

        // 6. Return iterator.
        iterator
    }

    fn traverser(&self) -> &TraverserCore {
        self.core.traverser()
    }

    // https://dom.spec.whatwg.org/#dom-nodeiterator-root
    pub(crate) fn root(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        Ok(node_to_js(cx, self, traversal::traverser_root(self.traverser())))
    }

    // https://dom.spec.whatwg.org/#dom-nodeiterator-referencenode
    pub(crate) fn reference_node(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        Ok(node_to_js(cx, self, self.core.reference_node()))
    }

    // https://dom.spec.whatwg.org/#dom-nodeiterator-pointerbeforereferencenode
    pub(crate) fn pointer_before_reference_node(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.core.pointer_before_reference_node())
    }

    // https://dom.spec.whatwg.org/#dom-nodeiterator-whattoshow
    pub(crate) fn what_to_show(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(traversal::traverser_what_to_show(self.traverser()))
    }

    // https://dom.spec.whatwg.org/#dom-nodeiterator-filter
    pub(crate) fn filter(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Gc<Object>>> {
        Ok(filter_to_js(cx, self.filter.as_ref()))
    }

    fn traverse(
        &self,
        cx: &BrandedCallContext<'_>,
        direction: NodeIteratorDirection,
    ) -> WebIdlResult<Option<CppInterface>> {
        traverse_with_filter(cx, self.filter.as_ref(), "NodeIterator is already active", |filter| {
            // SAFETY: The caller keeps the iterator alive, and the bindings run on the main thread.
            unsafe { traversal::node_iterator_traverse(&self.core, filter, direction) }
        })
    }

    // https://dom.spec.whatwg.org/#dom-nodeiterator-nextnode
    pub(crate) fn next_node(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        self.traverse(cx, NodeIteratorDirection::Next)
    }

    // https://dom.spec.whatwg.org/#dom-nodeiterator-previousnode
    pub(crate) fn previous_node(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        self.traverse(cx, NodeIteratorDirection::Previous)
    }

    // https://dom.spec.whatwg.org/#dom-nodeiterator-detach
    pub(crate) fn detach(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The detach() method steps are to do nothing.
        // NOTE: Its functionality (disabling a NodeIterator object) was removed, but the method itself is preserved
        //       for compatibility.
        Ok(())
    }
}
