/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TreeWalker, https://dom.spec.whatwg.org/#interface-treewalker
//!
//! The state of a walker but for its filter is a core that libweb_rust defines, see Rust/src/dom/traversal.rs, and
//! which the walker holds. libweb_rust runs the traversals on it.

use libjs_rust::api::{Gc, Object, Trace};
use libweb_rust::dom::traversal::{self, TraverserCore, TreeWalkerCore, TreeWalkerTraversal};

use super::node_iterator::{NodeFilter, filter_to_js, node_of_wrapper, node_to_js, traverse_with_filter};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

// https://dom.spec.whatwg.org/#treewalker
#[derive(Trace)]
pub(crate) struct TreeWalker {
    // https://dom.spec.whatwg.org/#concept-traversal-root
    // https://dom.spec.whatwg.org/#concept-traversal-whattoshow
    // https://dom.spec.whatwg.org/#concept-traversal-active
    // https://dom.spec.whatwg.org/#treewalker-current
    core: TreeWalkerCore,

    // https://dom.spec.whatwg.org/#concept-traversal-filter
    filter: Option<NodeFilter>,
}

impl Wrappable for TreeWalker {}

impl TreeWalker {
    // https://dom.spec.whatwg.org/#dom-document-createtreewalker
    pub(crate) fn create(
        cx: &BrandedCallContext<'_>,
        root: DomNode,
        what_to_show: u32,
        filter: Option<NodeFilter>,
    ) -> Ref<Self> {
        // 1. Let walker be a new TreeWalker object.
        // 2. Set walker’s root and walker’s current to root.
        // 3. Set walker’s whatToShow to whatToShow.
        // 4. Set walker’s filter to filter.
        // SAFETY: The root is live, and the bindings run on the main thread.
        let core = unsafe { traversal::new_tree_walker_core(root.cell(), what_to_show) };

        // 5. Return walker.
        allocate(cx.vm(), |_| Self { core, filter })
    }

    fn traverser(&self) -> &TraverserCore {
        self.core.traverser()
    }

    // https://dom.spec.whatwg.org/#dom-treewalker-root
    pub(crate) fn root(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        Ok(node_to_js(cx, self, traversal::traverser_root(self.traverser())))
    }

    // https://dom.spec.whatwg.org/#dom-treewalker-whattoshow
    pub(crate) fn what_to_show(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(traversal::traverser_what_to_show(self.traverser()))
    }

    // https://dom.spec.whatwg.org/#dom-treewalker-filter
    pub(crate) fn filter(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Gc<Object>>> {
        Ok(filter_to_js(cx, self.filter.as_ref()))
    }

    // https://dom.spec.whatwg.org/#dom-treewalker-currentnode
    pub(crate) fn current_node(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        // The currentNode getter steps are to return this’s current.
        Ok(node_to_js(cx, self, self.core.current_node()))
    }

    // https://dom.spec.whatwg.org/#dom-treewalker-currentnode
    pub(crate) fn set_current_node(&self, _: &BrandedCallContext<'_>, node: CppInterface) -> WebIdlResult<()> {
        // The currentNode setter steps are to set this’s current to the given value.
        let node = node_of_wrapper(node);
        // SAFETY: The node is live, and the bindings run on the main thread.
        unsafe { self.core.set_current_node(node.cell()) };
        Ok(())
    }

    fn traverse(
        &self,
        cx: &BrandedCallContext<'_>,
        traversal: TreeWalkerTraversal,
    ) -> WebIdlResult<Option<CppInterface>> {
        traverse_with_filter(cx, self.filter.as_ref(), "TreeWalker is already active", |filter| {
            // SAFETY: The caller keeps the walker alive, and the bindings run on the main thread.
            unsafe { traversal::tree_walker_traverse(&self.core, filter, traversal) }
        })
    }

    // https://dom.spec.whatwg.org/#dom-treewalker-parentnode
    pub(crate) fn parent_node(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        self.traverse(cx, TreeWalkerTraversal::ParentNode)
    }

    // https://dom.spec.whatwg.org/#dom-treewalker-firstchild
    pub(crate) fn first_child(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        self.traverse(cx, TreeWalkerTraversal::FirstChild)
    }

    // https://dom.spec.whatwg.org/#dom-treewalker-lastchild
    pub(crate) fn last_child(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        self.traverse(cx, TreeWalkerTraversal::LastChild)
    }

    // https://dom.spec.whatwg.org/#dom-treewalker-previoussibling
    pub(crate) fn previous_sibling(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        self.traverse(cx, TreeWalkerTraversal::PreviousSibling)
    }

    // https://dom.spec.whatwg.org/#dom-treewalker-nextsibling
    pub(crate) fn next_sibling(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        self.traverse(cx, TreeWalkerTraversal::NextSibling)
    }

    // https://dom.spec.whatwg.org/#dom-treewalker-previousnode
    pub(crate) fn previous_node(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        self.traverse(cx, TreeWalkerTraversal::PreviousNode)
    }

    // https://dom.spec.whatwg.org/#dom-treewalker-nextnode
    pub(crate) fn next_node(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        self.traverse(cx, TreeWalkerTraversal::NextNode)
    }
}
