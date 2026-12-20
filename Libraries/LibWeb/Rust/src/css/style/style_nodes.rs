/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The nodes of a document by their style node identity, and the tree scopes numbered for its shadow roots, which the
//! document host keeps. The engine plans in identities, and turning a plan back into nodes reads the table here, which
//! holds each node strongly from the identity's registration until it is unregistered.
//!
//! Tree scopes are numbered per document, with zero naming the document's own scope. A scope is never numbered twice, so
//! a sheet detached with an identity that has been retired detaches nothing rather than something else.

use core::ffi::c_void;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use libgc_api::Visitor;
use libgc_api::capi::GCVisitor;

use super::tree::{StyleNodeID, TreeScopeID};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::{NodeRef, RawNullableNodeRef};
use crate::editing::document_editing::WeakNode;
use crate::render_state::DocumentHost;

crate::stage::main_thread_ffi_entries!();

unsafe extern "C" {
    /// Publishes what the attributes of `element`, an SVG or MathML element, say beyond its style, which its
    /// registration under its first style node starts.
    fn web_css_publish_attribute_facts_of_registered_element(element: &NodeCell);
}

/// A tree scope and the shadow root it numbers, which the table holds weakly.
struct NumberedTreeScope {
    tree_scope: TreeScopeID,
    shadow_root: WeakNode,
}

#[derive(Default)]
pub(crate) struct StyleNodes {
    /// Indexed by the identity of an element, a shadow root or the document.
    elements: RefCell<Vec<NodeMember>>,
    /// Indexed by the text index of a text node's identity.
    texts: RefCell<Vec<NodeMember>>,
    /// The element identities that left their nodes since a rendering update last took in what the lanes reported.
    retired_beside_lanes: RefCell<HashSet<u32>>,
    /// The root each scope numbers, in the order of the scopes, which only grow. The entries of roots that died or moved
    /// to another document are dropped as more scopes are numbered, so that the table stays about as big as the set of
    /// numbered roots alive in it.
    tree_scopes: RefCell<Vec<NumberedTreeScope>>,
    last_tree_scope: Cell<u32>,
    tree_scopes_after_last_prune: Cell<usize>,
}

fn register_node(nodes: &mut Vec<NodeMember>, index: usize, node: NodeRef) {
    // Fresh identities normally arrive in order. Only fill a gap if a later
    // identity arrives first, as a shadow root can before an element.
    if index == nodes.len() {
        nodes.push(NodeMember::new(node.pointer()));
        return;
    }
    if index > nodes.len() {
        nodes.resize_with(index + 1, NodeMember::null);
    }
    nodes[index].set(Some(node.pointer()));
}

/// Whether the root a scope numbered no longer holds it in `document`. An adopted root gives its scope up, and the
/// document it moved to numbers it again, perhaps with this number.
fn tree_scope_is_retired(document: NodeRef, tree_scope: TreeScopeID, shadow_root: Option<NodeRef>) -> bool {
    shadow_root.is_none_or(|shadow_root| {
        shadow_root.document() != document
            || shadow_root
                .document_fragment_core()
                .is_none_or(|core| core.style_engine_tree_scope() != tree_scope)
    })
}

impl StyleNodes {
    /// Makes `node` the node `style_node` names.
    pub(crate) fn register(&self, style_node: StyleNodeID, node: NodeRef) {
        if let Some(index) = style_node.text_index() {
            register_node(&mut self.texts.borrow_mut(), index as usize, node);
            return;
        }
        register_node(&mut self.elements.borrow_mut(), style_node.element_slot(), node);
        // NB: An HTML element is neither of the kinds that publish facts here, which most elements are spared asking.
        if node.class_id().is_a(NodeClassId::HTMLElement)
            || !(node.class_id().is_a(NodeClassId::SVGElement) || node.class_id().is_a(NodeClassId::MathMLElement))
        {
            return;
        }
        // SAFETY: The node is live, and the table now keeps it alive.
        unsafe { web_css_publish_attribute_facts_of_registered_element(node.cell()) };
    }

    /// Forgets the node `style_node` names, as it leaves its node.
    pub(crate) fn unregister(&self, host: &DocumentHost, style_node: StyleNodeID) {
        if let Some(index) = style_node.text_index() {
            if let Some(slot) = self.texts.borrow().get(index as usize) {
                slot.set(None);
            }
            return;
        }
        let in_table = self
            .elements
            .borrow()
            .get(style_node.element_slot())
            .map(|slot| slot.set(None))
            .is_some();
        if in_table {
            self.retired_beside_lanes.borrow_mut().insert(style_node.raw());
            host.consume_element_style_input(style_node);
        }
    }

    pub(crate) fn node(&self, style_node: StyleNodeID) -> Option<NodeRef> {
        let nodes = match style_node.text_index() {
            Some(_) => self.texts.borrow(),
            None => self.elements.borrow(),
        };
        let index = style_node
            .text_index()
            .map_or(style_node.element_slot(), |index| index as usize);
        // SAFETY: The table keeps the nodes it holds alive.
        nodes.get(index).and_then(|slot| unsafe { NodeRef::from_member(slot) })
    }

    /// The node an identity the render clock's lanes report names, or none where the identity left its node since the
    /// rendering update the lanes follow took them in last: the identity may name another node by now, which the
    /// lanes, on a fork of the render state from before, never saw.
    fn lane_node(&self, style_node: StyleNodeID) -> Option<NodeRef> {
        if self.retired_beside_lanes.borrow().contains(&style_node.raw()) {
            return None;
        }
        self.node(style_node)
    }

    /// The scope the tree whose root is `document_or_shadow_root` stands in. A shadow root's scope is numbered once and
    /// kept for as long as the root belongs to its document, which is what makes an attach and its later detach name the
    /// same thing.
    pub(crate) fn tree_scope_of(&self, document_or_shadow_root: NodeRef) -> TreeScopeID {
        let Some(core) = document_or_shadow_root
            .is_shadow_root()
            .then(|| document_or_shadow_root.document_fragment_core())
            .flatten()
        else {
            return TreeScopeID::DOCUMENT;
        };
        if core.style_engine_tree_scope() == TreeScopeID::DOCUMENT {
            let tree_scope = self.allocate_tree_scope(document_or_shadow_root);
            core.set_style_engine_tree_scope(tree_scope);
        }
        core.style_engine_tree_scope()
    }

    fn allocate_tree_scope(&self, shadow_root: NodeRef) -> TreeScopeID {
        let document = shadow_root.document();
        let shadow_root_weak = WeakNode::new(shadow_root);
        let mut tree_scopes = self.tree_scopes.borrow_mut();
        // OPTIMIZATION: A page that keeps making and dropping shadow roots, such as the user-agent shadow tree of each
        //               form control in a list it renders again, numbers a scope for each. The entries of the retired
        //               ones are dropped once they could make up half of the table, which keeps every walk over it
        //               proportional to the roots alive in it, at a constant cost per scope numbered.
        if tree_scopes.len() >= 64.max(2 * self.tree_scopes_after_last_prune.get()) {
            tree_scopes.retain(|entry| !tree_scope_is_retired(document, entry.tree_scope, entry.shadow_root.get()));
            self.tree_scopes_after_last_prune.set(tree_scopes.len());
        }
        // NB: A number is never given out twice, not even once the root it numbered is gone.
        let tree_scope = self
            .last_tree_scope
            .get()
            .checked_add(1)
            .expect("tree scope numbers left");
        self.last_tree_scope.set(tree_scope);
        tree_scopes.push(NumberedTreeScope {
            tree_scope: TreeScopeID(tree_scope),
            shadow_root: shadow_root_weak,
        });
        TreeScopeID(tree_scope)
    }

    /// The shadow root `tree_scope` numbers, while it lives and still belongs to `document`.
    fn shadow_root_for_tree_scope(&self, document: NodeRef, tree_scope: TreeScopeID) -> Option<NodeRef> {
        let tree_scopes = self.tree_scopes.borrow();
        let index = tree_scopes
            .binary_search_by_key(&tree_scope.0, |entry| entry.tree_scope.0)
            .ok()?;
        let shadow_root = tree_scopes[index].shadow_root.get();
        (!tree_scope_is_retired(document, tree_scope, shadow_root)).then_some(shadow_root?)
    }

    /// The first shadow root numbered after `*tree_scope` and no later than `last`, while it lives and still belongs to
    /// `document`, whose scope it leaves in `*tree_scope`.
    fn next_shadow_root(&self, document: NodeRef, tree_scope: &mut u32, last: u32) -> Option<NodeRef> {
        let tree_scopes = self.tree_scopes.borrow();
        let start = tree_scopes.partition_point(|entry| entry.tree_scope.0 <= *tree_scope);
        tree_scopes[start..]
            .iter()
            .take_while(|entry| entry.tree_scope.0 <= last)
            .find_map(|entry| {
                let shadow_root = entry.shadow_root.get();
                *tree_scope = entry.tree_scope.0;
                (!tree_scope_is_retired(document, entry.tree_scope, shadow_root)).then_some(shadow_root?)
            })
    }

    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: The collector traces while the main thread is stopped, and the main thread never stops while it
        //         changes the tables, as nothing it calls with them borrowed allocates.
        let (elements, texts) = unsafe { (&*self.elements.as_ptr(), &*self.texts.as_ptr()) };
        for slot in elements.iter().chain(texts) {
            visitor.visit_member(slot);
        }
    }
}

/// The node `style_node` names in the document of `host`, or none.
pub(crate) fn node_for_style_node(document: NodeRef, style_node: u32) -> Option<NodeRef> {
    let host = document.document_core().style_engine_host()?;
    host.engine_memo().style_nodes.node(StyleNodeID::from_raw(style_node)?)
}

/// Forgets the node `style_node` names in the document of `host`, as it leaves its node.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_unregister_style_node(host: &DocumentHost, style_node: u32) {
    if let Some(style_node) = StyleNodeID::from_raw(style_node) {
        host.engine_memo().style_nodes.unregister(host, style_node);
    }
}

/// The node `style_node` names in the document of `host`, or null.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread. The caller roots the node before it next calls into
/// anything that may collect.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_node_for_style_node(host: &DocumentHost, style_node: u32) -> RawNullableNodeRef {
    StyleNodeID::from_raw(style_node)
        .and_then(|style_node| host.engine_memo().style_nodes.node(style_node))
        .into()
}

/// The node an identity the render clock's lanes report names in the document of `host`, or null where the identity
/// left its node since a rendering update last took in what the lanes reported.
///
/// # Safety
///
/// As for [`style_engine_node_for_style_node`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_node_for_lane_style_node(
    host: &DocumentHost,
    style_node: u32,
) -> RawNullableNodeRef {
    StyleNodeID::from_raw(style_node)
        .and_then(|style_node| host.engine_memo().style_nodes.lane_node(style_node))
        .into()
}

/// The number of element identities the document of `host` has a slot for, which every identity of an element, a shadow
/// root or the document is less than.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_element_style_node_slot_count(host: &DocumentHost) -> u32 {
    host.engine_memo().style_nodes.elements.borrow().len() as u32
}

/// Forgets the identities that left their nodes, once a rendering update took in what the lanes reported.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_forget_style_nodes_retired_beside_lanes(host: &DocumentHost) {
    host.engine_memo().style_nodes.retired_beside_lanes.borrow_mut().clear();
}

/// The scope the tree whose root is `document_or_shadow_root` stands in, numbered in the document of `host`, which is
/// the root's node document, as it first needs one.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, and `document_or_shadow_root` a live node of its
/// document.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_tree_scope_of(host: &DocumentHost, document_or_shadow_root: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread(host) };
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { NodeRef::from_cell(document_or_shadow_root, &main_thread) };
    host.engine_memo().style_nodes.tree_scope_of(node).0
}

/// The shadow root `tree_scope` numbers in `document`, the document of `host`, while it lives and still belongs to it,
/// or null.
///
/// # Safety
///
/// As for [`style_engine_tree_scope_of`], and the caller roots the shadow root before it next calls into anything that
/// may collect.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_shadow_root_for_tree_scope(
    host: &DocumentHost,
    document: &NodeCell,
    tree_scope: u32,
) -> RawNullableNodeRef {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread(host) };
    // SAFETY: Guaranteed by the caller.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    host.engine_memo()
        .style_nodes
        .shadow_root_for_tree_scope(document, TreeScopeID(tree_scope))
        .into()
}

/// The last tree scope numbered in the document of `host`, or zero.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_last_tree_scope(host: &DocumentHost) -> u32 {
    host.engine_memo().style_nodes.last_tree_scope.get()
}

/// The first shadow root numbered in `document`, the document of `host`, after `*tree_scope` and no later than `last`,
/// while it lives and still belongs to it, whose scope it leaves in `*tree_scope`, or null once there is none.
///
/// # Safety
///
/// As for [`style_engine_shadow_root_for_tree_scope`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_next_numbered_shadow_root(
    host: &DocumentHost,
    document: &NodeCell,
    tree_scope: &mut u32,
    last: u32,
) -> RawNullableNodeRef {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread(host) };
    // SAFETY: Guaranteed by the caller.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    host.engine_memo()
        .style_nodes
        .next_shadow_root(document, tree_scope, last)
        .into()
}

/// Visits each node the document of `host` names by a style node identity.
///
/// # Safety
///
/// `host` must be a live document host, and `visitor` a visitor LibGC passed the visit_edges() of its document's
/// StyleComputer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_visit_style_nodes(host: &DocumentHost, visitor: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    host.engine_memo()
        .style_nodes
        .trace(&mut unsafe { Visitor::from_raw(visitor.cast::<GCVisitor>()) });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::node_core::NodeType;
    use crate::dom::test_tree::node;
    use crate::stage::MainThread;

    #[test]
    fn registration_can_leave_a_gap_and_fill_it_later() {
        let main_thread = MainThread::for_test();
        let mut nodes = Vec::new();
        let first = NodeRef::from(node(&main_thread, NodeType::ELEMENT_NODE));
        let next = NodeRef::from(node(&main_thread, NodeType::ELEMENT_NODE));
        let later = NodeRef::from(node(&main_thread, NodeType::ELEMENT_NODE));
        register_node(&mut nodes, 0, first);
        register_node(&mut nodes, 2, later);
        assert!(nodes[1].get().is_none());
        register_node(&mut nodes, 1, next);
        assert_eq!(nodes.len(), 3);
        for (slot, expected) in nodes.iter().zip([first, next, later]) {
            assert!(slot.get() == Some(expected.pointer()));
        }
    }
}
