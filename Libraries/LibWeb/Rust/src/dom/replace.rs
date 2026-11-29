/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Replacing a child of a parent with a node, and all of a parent's children with a node.
//! https://dom.spec.whatwg.org/#concept-node-replace
//! https://dom.spec.whatwg.org/#concept-node-replace-all

use super::adopt::adopt;
use super::insert::insert;
use super::insert::insert_as_children_of_unobservable_fragment;
use super::insert::push_children;
use super::insert::with_nodes_to_insert;
use super::mutation_observers::queue_a_tree_mutation_record;
use super::node::NodeCell;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::node_ref::RawNullableNodeRef;
use super::pre_insert::ChildrenToExclude;
use super::pre_insert::PreInsertValidity;
use super::pre_insert::ensure_pre_insert_validity_of;
use super::remove::remove;
use super::remove::remove_all_children;
use super::rooted_nodes::RootedNodeListCore;
use super::rooted_nodes::RootedNodes;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// https://dom.spec.whatwg.org/#concept-node-replace
///
/// `nodes` are the nodes of step 8, which the caller collects with with_nodes_to_insert(). Answers which DOMException to
/// throw where step 1 throws one.
pub(super) fn replace(
    main_thread: &mut MainThread<'_>,
    child: NodeRef,
    node: NodeRef,
    parent: NodeRef,
    nodes: &[NodeRef],
) -> PreInsertValidity {
    // To replace a node child with a node node within a node parent:

    // 1. Ensure pre-insert validity given node, parent, child, and « child ».
    let validity = ensure_pre_insert_validity_of(main_thread, node, parent, Some(child), ChildrenToExclude::Child);
    if validity != PreInsertValidity::Valid {
        return validity;
    }

    // 2. Let referenceChild be child’s next sibling.
    let mut reference_child = child.next_sibling();

    // 3. If referenceChild is node, then set referenceChild to node’s next sibling.
    if reference_child == Some(node) {
        reference_child = node.next_sibling();
    }

    // 4. Let previousSibling be child’s previous sibling.
    let previous_sibling = child.previous_sibling();

    // 5. Let removedNodes be the empty set.
    let mut removed_nodes: &[NodeRef] = &[];

    // 6. Adopt node into parent’s node document.
    adopt(main_thread, node, parent.document());

    // 7. If child’s parent is non-null:
    //    NOTE: The above can only be false if child is node.
    let child_list = [child];
    if child.parent().is_some() {
        // 1. Set removedNodes to « child ».
        removed_nodes = &child_list;

        // 2. Remove child with suppressObservers set to true.
        remove(main_thread, child, true);
    }

    // 8. Let nodes be node’s children if node is a DocumentFragment node; otherwise « node ».
    // NB: The caller collected them before step 1. Nothing the steps since then run can change the children of a
    //     DocumentFragment, which is in no tree the removal of child touches.

    // AD-HOC: Since removing the child may have executed arbitrary code, we have to verify the sanity of inserting
    //         node before referenceChild again, as well as child not being reinserted elsewhere.
    if reference_child
        .is_none_or(|reference_child| reference_child.parent() == Some(parent) && child.parent().is_none())
    {
        // 9. Insert node into parent before referenceChild with suppressObservers set to true.
        insert(main_thread, node, nodes, parent, reference_child, true);
    }

    // 10. Queue a tree mutation record for parent with nodes, removedNodes, previousSibling, and referenceChild.
    queue_a_tree_mutation_record(
        main_thread,
        parent,
        nodes,
        removed_nodes,
        previous_sibling,
        reference_child,
    );

    // 11. Return child.
    PreInsertValidity::Valid
}

/// https://dom.spec.whatwg.org/#concept-node-replace-all
///
/// `added_nodes` and `removed_nodes` are the lists of steps 1 to 4, which the caller collects, see
/// replace_all_collecting().
///
/// AD-HOC: With a null `node` and `added_nodes` that are not empty, inserts `added_nodes`, which have no parent and are
///         no DocumentFragment, as if `node` were a DocumentFragment that holds them and that no one can observe,
///         without making one.
pub(super) fn replace_all(
    main_thread: &mut MainThread<'_>,
    node: Option<NodeRef>,
    parent: NodeRef,
    added_nodes: &[NodeRef],
    removed_nodes: &[NodeRef],
) {
    // To replace all with a node or null node within a node parent:

    // 1. Let removedNodes be parent’s children.
    // 2. Let addedNodes be the empty set.
    // 3. If node is a DocumentFragment node, then set addedNodes to node’s children.
    // 4. Otherwise, if node is non-null, set addedNodes to « node ».
    // NB: The caller collected both lists.

    // 5. Remove all parent’s children, in tree order, with suppressObservers set to true.
    remove_all_children(main_thread, parent, true);

    // 6. If node is non-null, then insert node into parent before null with suppressObservers set to true.
    match node {
        Some(node) => insert(main_thread, node, added_nodes, parent, None, true),
        None => insert_as_children_of_unobservable_fragment(main_thread, added_nodes, parent),
    }

    // 7. If either addedNodes or removedNodes is not empty, then queue a tree mutation record for parent with
    //    addedNodes, removedNodes, null, and null.
    if !added_nodes.is_empty() || !removed_nodes.is_empty() {
        queue_a_tree_mutation_record(main_thread, parent, added_nodes, removed_nodes, None, None);
    }
}

/// Replace all with `node` or null within `parent`, collecting the lists of steps 1 to 4 into `list`, above the nodes
/// it holds as the call starts.
/// https://dom.spec.whatwg.org/#concept-node-replace-all
pub(crate) fn replace_all_collecting(
    main_thread: &mut MainThread<'_>,
    node: Option<NodeRef>,
    parent: NodeRef,
    list: &mut RootedNodes<'_>,
) {
    // 1. Let removedNodes be parent’s children.
    let start = list.len();
    push_children(parent, list);
    let added_start = list.len();

    // 2. Let addedNodes be the empty set.
    // 3. If node is a DocumentFragment node, then set addedNodes to node’s children.
    // 4. Otherwise, if node is non-null, set addedNodes to « node ».
    let single_node;
    let added_nodes: &[NodeRef] = match node {
        Some(node) if node.node_type() == NodeType::DOCUMENT_FRAGMENT_NODE => {
            push_children(node, list);
            &list.as_slice()[added_start..]
        }
        Some(node) => {
            single_node = [node];
            &single_node
        }
        None => &[],
    };
    let removed_nodes = &list.as_slice()[start..added_start];
    replace_all(main_thread, node, parent, added_nodes, removed_nodes);
    list.truncate(start);
}

/// Replaces `child` with `node` within `parent`, for DOM::Node, and answers which DOMException to throw if it throws
/// one. `list` holds the nodes of step 8.
///
/// # Safety
///
/// The nodes must be live and rooted for the call, `list` the core of an empty DOM::RootedNodeList that lives for the
/// call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_replace(
    parent: &NodeCell,
    node: &NodeCell,
    list: &RootedNodeListCore,
    child: &NodeCell,
) -> PreInsertValidity {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let reference = |cell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let (parent, node, child) = (reference(parent), reference(node), reference(child));
    // SAFETY: The list lives for the call, and only this code uses it.
    let mut list = unsafe { RootedNodes::from_core(list) };
    // 8. Let nodes be node’s children if node is a DocumentFragment node; otherwise « node ».
    // NB: Collected before step 1, see replace().
    with_nodes_to_insert(node, &mut list, |nodes| {
        replace(&mut main_thread, child, node, parent, nodes)
    })
}

/// Replaces all of `parent`'s children with `node`, or with nothing where it is null, for DOM::Node. `list` holds the
/// lists of steps 1 to 4.
///
/// # Safety
///
/// The nodes must be live and rooted for the call, `list` the core of an empty DOM::RootedNodeList that lives for the
/// call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_replace_all(parent: &NodeCell, node: RawNullableNodeRef, list: &RootedNodeListCore) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let parent = unsafe { NodeRef::from_cell(parent, &main_thread) };
    // SAFETY: The list lives for the call, and only this code uses it.
    let mut list = unsafe { RootedNodes::from_core(list) };
    replace_all_collecting(&mut main_thread, node.into(), parent, &mut list);
}

/// Replaces all of `parent`'s children with `added_nodes`, which have no parent and are no DocumentFragment, as if they
/// were the children of a DocumentFragment no one can observe, see replace_all(), for DOM::Node. `list` holds the
/// removed nodes.
///
/// # Safety
///
/// The nodes must be live and rooted for the call, `list` the core of an empty DOM::RootedNodeList that lives for the
/// call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_replace_all_with_nodes(
    parent: &NodeCell,
    added_nodes: ak::Span<'_, NodeRef>,
    list: &RootedNodeListCore,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let parent = unsafe { NodeRef::from_cell(parent, &main_thread) };
    // SAFETY: The list lives for the call, and only this code uses it.
    let mut list = unsafe { RootedNodes::from_core(list) };
    push_children(parent, &mut list);
    replace_all(&mut main_thread, None, parent, added_nodes.as_slice(), list.as_slice());
}
