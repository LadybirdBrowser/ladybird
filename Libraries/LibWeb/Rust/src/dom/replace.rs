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
use super::node_ref::NodeRef;
use super::node_ref::RawNullableNodeRef;
use super::pre_insert::ChildrenToExclude;
use super::pre_insert::PreInsertValidity;
use super::pre_insert::ensure_pre_insert_validity_of;
use super::remove::DescendantRemoval;
use super::remove::remove;
use super::remove::remove_all_children_with_steps;
use super::rooted_nodes::RootedNodeListCore;
use super::rooted_nodes::RootedNodes;
use crate::dom::entry_node::EntryNode;
use crate::stage::MainThread;

/// https://dom.spec.whatwg.org/#concept-node-replace
///
/// Answers which DOMException to throw where step 1 throws one.
pub(crate) fn replace(
    main_thread: &mut MainThread<'_>,
    child: NodeRef,
    node: NodeRef,
    parent: NodeRef,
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
    let mut previous_sibling = child.previous_sibling();

    // 5. Let removedNodes be the empty set.
    let mut removed_nodes: &[NodeRef] = &[];

    // 6. Adopt node into parent’s node document.
    adopt(main_thread, node, parent.document());

    // 7. If child’s parent is non-null:
    //    NOTE: The above can only be false if child is node.
    // AD-HOC: Adopting node can run script, which can move child too. Child is then left where that script put it.
    let child_list = [child];
    if child != node && child.parent() == Some(parent) {
        // NB: Adopting node can have taken it from before child, and its script can have changed the siblings.
        previous_sibling = child.previous_sibling();

        // 1. Set removedNodes to « child ».
        removed_nodes = &child_list;

        // 2. Remove child with suppressObservers set to true.
        remove(main_thread, child, true);
    }

    // 8. Let nodes be node’s children if node is a DocumentFragment node; otherwise « node ».
    with_nodes_to_insert(main_thread, node, None, |main_thread, nodes| {
        // AD-HOC: Nothing is inserted where script that the steps above ran put node or child into a tree again. What
        //         else that script can have changed, insert() checks.
        let inserted = if node.parent().is_none() && child.parent().is_none() {
            // 9. Insert node into parent before referenceChild with suppressObservers set to true.
            insert(main_thread, node, nodes, parent, reference_child, true)
        } else {
            Some(Vec::new())
        };
        let nodes = inserted.as_deref().unwrap_or(nodes);

        // 10. Queue a tree mutation record for parent with nodes, removedNodes, previousSibling, and referenceChild.
        if !nodes.is_empty() || !removed_nodes.is_empty() {
            queue_a_tree_mutation_record(
                main_thread,
                parent,
                nodes,
                removed_nodes,
                previous_sibling,
                reference_child,
            );
        }
    });

    // 11. Return child.
    PreInsertValidity::Valid
}

/// https://dom.spec.whatwg.org/#concept-node-replace-all
///
/// `removed_nodes` is the list of step 1, which the caller collects, see replace_all_collecting().
///
/// AD-HOC: With a null `node`, inserts `nodes_without_fragment`, which have no parent and are no DocumentFragment, as
///         if `node` were a DocumentFragment that holds them and that no one can observe, without making one.
pub(super) fn replace_all(
    main_thread: &mut MainThread<'_>,
    node: Option<NodeRef>,
    parent: NodeRef,
    nodes_without_fragment: &[NodeRef],
    removed_nodes: &[NodeRef],
    descendants: DescendantRemoval,
) {
    // To replace all with a node or null node within a node parent:

    // 1. Let removedNodes be parent’s children.
    // 2. Let addedNodes be the empty set.
    // 3. If node is a DocumentFragment node, then set addedNodes to node’s children.
    // 4. Otherwise, if node is non-null, set addedNodes to « node ».
    // NB: The caller collected removedNodes, and addedNodes are collected after step 5, which can run script.

    // 5. Remove all parent’s children, in tree order, with suppressObservers set to true.
    remove_all_children_with_steps(main_thread, parent, true, descendants);

    // 6. If node is non-null, then insert node into parent before null with suppressObservers set to true.
    // 7. If either addedNodes or removedNodes is not empty, then queue a tree mutation record for parent with
    //    addedNodes, removedNodes, null, and null.
    let queue_record = |main_thread: &mut MainThread<'_>, added_nodes: &[NodeRef]| {
        if !added_nodes.is_empty() || !removed_nodes.is_empty() {
            queue_a_tree_mutation_record(main_thread, parent, added_nodes, removed_nodes, None, None);
        }
    };
    if let Some(node) = node {
        with_nodes_to_insert(main_thread, node, None, |main_thread, nodes| {
            let inserted = insert(main_thread, node, nodes, parent, None, true);
            queue_record(main_thread, inserted.as_deref().unwrap_or(nodes));
        });
    } else {
        let inserted = insert_as_children_of_unobservable_fragment(main_thread, nodes_without_fragment, parent);
        queue_record(main_thread, inserted.as_deref().unwrap_or(nodes_without_fragment));
    }
}

/// Replace all with `node` or null within `parent`, collecting the list of step 1 into `list`, above the nodes it holds
/// as the call starts.
/// https://dom.spec.whatwg.org/#concept-node-replace-all
pub(crate) fn replace_all_collecting(
    main_thread: &mut MainThread<'_>,
    node: Option<NodeRef>,
    parent: NodeRef,
    list: &mut RootedNodes<'_>,
) {
    // 1. Let removedNodes be parent’s children.
    // A single child stays rooted on the stack, as in with_nodes_to_insert().
    let first = parent.first_child();
    let start = list.len();
    if first != parent.last_child() {
        push_children(parent, list);
    }
    let removed_nodes = if list.len() == start {
        first.as_slice()
    } else {
        &list.as_slice()[start..]
    };
    replace_all(
        main_thread,
        node,
        parent,
        &[],
        removed_nodes,
        DescendantRemoval::RunSteps,
    );
    list.truncate(start);
}

/// Replaces all of `parent`'s children with `nodes`, which have no parent and are no DocumentFragment, as if they were
/// the children of a DocumentFragment no one can observe, see replace_all(). Leaves the removed nodes in `nodes` too.
pub(crate) fn replace_all_with_nodes(
    main_thread: &mut MainThread<'_>,
    parent: NodeRef,
    nodes: &mut RootedNodes<'_>,
    descendants: DescendantRemoval,
) {
    let added_count = nodes.len();
    push_children(parent, nodes);
    let (added_nodes, removed_nodes) = nodes.as_slice().split_at(added_count);
    replace_all(main_thread, None, parent, added_nodes, removed_nodes, descendants);
}

/// Replaces `child` with `node` within `parent`, for DOM::Node, and answers which DOMException to throw if it throws
/// one.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_replace(parent: EntryNode<'_>, node: &NodeCell, child: &NodeCell) -> PreInsertValidity {
    let (mut main_thread, parent) = parent.enter();
    let node = NodeRef::from_cell(node, &main_thread);
    let child = NodeRef::from_cell(child, &main_thread);
    replace(&mut main_thread, child, node, parent)
}

/// Replaces all of `parent`'s children with `node`, or with nothing where it is null, for DOM::Node. `list` holds the
/// lists of steps 1 to 4.
///
/// # Safety
///
/// The nodes must be live and rooted for the call, `list` the core of an empty DOM::RootedNodeList that lives for the
/// call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_replace_all(
    parent: EntryNode<'_>,
    node: RawNullableNodeRef,
    list: &RootedNodeListCore,
) {
    let (mut main_thread, parent) = parent.enter();
    // SAFETY: The list lives for the call, and only this code uses it.
    let mut list = unsafe { RootedNodes::from_core(list) };
    replace_all_collecting(&mut main_thread, node.into(), parent, &mut list);
}
