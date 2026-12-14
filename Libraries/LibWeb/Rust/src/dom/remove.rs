/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Removing a node from its parent.
//! https://dom.spec.whatwg.org/#concept-node-remove

use super::element::is_custom;
use super::hooks;
use super::hooks::IsSubtreeRoot;
use super::hooks::RemovalFacts;
use super::id_map;
use super::links;
use super::links::SubtreeRoots;
use super::mutation_observers::add_transient_registered_observers;
use super::mutation_observers::may_add_transient_registered_observers;
use super::mutation_observers::queue_a_tree_mutation_record;
use super::node::NodeCell;
use super::node_ref::NodeRef;
use super::range::live_range_pre_remove_steps;
use super::range::live_range_pre_remove_steps_for_all_children;
use super::slots::assign_slots_after_unlinking;
use super::steps::RemovalSubtreeFacts;
use super::steps::after_removal_unlink_does_nothing;
use super::steps::character_data_removing_steps_do_nothing;
use super::steps::removing_steps_do_nothing;
use super::traversal::run_node_iterator_pre_remove_steps;
use super::tree::for_each_shadow_including_descendant;
use super::tree::for_each_shadow_including_inclusive_descendant;
use super::tree_version::bump_dom_tree_version;
use super::tree_version::dom_tree_version;
use crate::html::custom_element_reactions::enqueue_a_custom_element_callback_reaction;
use crate::html::custom_element_registry::LifecycleCallback;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// https://dom.spec.whatwg.org/#concept-node-remove
pub(crate) fn remove(main_thread: &mut MainThread<'_>, node: NodeRef, suppress_observers: bool) {
    // To remove a node node, with an optional boolean suppressObservers (default false):

    // 1. Let parent be node’s parent.
    let parent = node.parent();

    // 2. Assert: parent is non-null.
    let parent = parent.expect("a removed node has a parent");

    // NB: The callback does what the removal does for the editing history, the page, list numbering, slots, layout and
    //     the style engine while the subtree still stands where it did, see hooks::prepare_removal().
    let facts = hooks::prepare_removal(main_thread, node, parent, None);

    // 3. Run the live range pre-remove steps, given node.
    live_range_pre_remove_steps(main_thread, node);

    // 4. For each NodeIterator object iterator whose root’s node document is node’s node document: run the NodeIterator
    //    pre-remove steps given node and iterator.
    run_node_iterator_pre_remove_steps(main_thread, node);

    // 5. Let oldPreviousSibling be node’s previous sibling.
    let old_previous_sibling = node.previous_sibling();

    // 6. Let oldNextSibling be node’s next sibling.
    let old_next_sibling = node.next_sibling();

    let parent_root = parent.root();

    // 7. Remove node from its parent’s children.
    let roots = subtree_roots_for_removal(node, parent_root, facts);
    links::remove_child_with_subtree_roots(main_thread, parent, node, roots);

    // 8. If node is assigned, then run assign slottables for node’s assigned slot.
    // 9. If parent’s root is a shadow root, and parent is a slot whose assigned nodes is the empty list, then run signal
    //    a slot change for parent.
    // 10. If node has an inclusive descendant that is a slot:
    //     1. Run assign slottables for a tree with parent’s root.
    //     2. Run assign slottables for a tree with node.
    assign_slots_and_finish_unlinking(main_thread, node, parent, parent_root, facts);

    run_removing_steps_for_subtree(
        main_thread,
        node,
        parent,
        parent_root,
        facts.was_tracked_by_style_engine,
    );

    // 15. Add transient registered observers given node and parent.
    add_transient_registered_observers(main_thread, node, parent);

    // 16. If suppressObservers is false, then queue a tree mutation record for parent with « », « node »,
    //     oldPreviousSibling, and oldNextSibling.
    if !suppress_observers {
        queue_a_tree_mutation_record(
            main_thread,
            parent,
            &[],
            &[node],
            old_previous_sibling,
            old_next_sibling,
        );
    }

    // 17. Run the children changed steps for parent.
    hooks::finish_removal(main_thread, node, parent, old_previous_sibling);

    bump_dom_tree_version(main_thread, parent);

    // NB: The removed node heads a tree of its own again. Anything cached on it from the last time it did must not
    //     survive the changes made under it while it was part of another tree, which were counted against that tree.
    bump_dom_tree_version(main_thread, node);
}

/// Removes all of `parent`'s children, in tree order, with `suppress_observers`.
/// https://dom.spec.whatwg.org/#concept-node-remove
pub(crate) fn remove_all_children(main_thread: &mut MainThread<'_>, parent: NodeRef, suppress_observers: bool) {
    // AD-HOC: The remove algorithm for each child in tree order. The steps that concern only the parent run once for
    //         all of the children, as noted under each. Nothing that runs between two removals can run script.

    if parent.first_child().is_none() {
        return;
    }

    // NB: The callback tells the editing history and consumes the deferred style change events, once for all of the
    //     children.
    let mut children_removal = hooks::begin_removing_all_children(main_thread, parent);
    let parent_root = parent.root();

    // 3. Run the live range pre-remove steps, given node.
    // NB: Run once for all of the children before any is removed. Each child is the first child when its turn comes,
    //     and the steps for every child together leave each boundary point that was in a child or on parent at
    //     (parent, 0).
    live_range_pre_remove_steps_for_all_children(main_thread, parent);

    // OPTIMIZATION: Whether step 15 may add a transient registered observer depends on the registered observers of
    //               parent's inclusive ancestors alone, the same for every child, and step 15 adds observers only to
    //               the removed child, which is no inclusive ancestor of parent. So it is worked out once for all of
    //               them. Script can run as a child leaves, as that of an iframe's document can, and register an
    //               observer or move parent, so a no is worked out again where an observer was appended or parent's
    //               tree changed since the last child left.
    let mut step_15_may_add_observers = may_add_transient_registered_observers(parent);
    let mut observer_appends = parent.document_core().registered_observer_appends();
    let mut parent_tree_version = dom_tree_version(parent);

    while let Some(node) = parent.first_child() {
        // 1. Let parent be node’s parent.
        // 2. Assert: parent is non-null.
        // NB: The parent is the parent of every child removed here.

        // NB: The callback does what the removal does for the page, list numbering, slots, layout and the style engine
        //     while the subtree still stands where it did, and keeps what every child shares in children_removal.
        let facts = hooks::prepare_removal(main_thread, node, parent, Some(&mut children_removal));

        // 4. For each NodeIterator object iterator whose root’s node document is node’s node document: run the
        //    NodeIterator pre-remove steps given node and iterator.
        run_node_iterator_pre_remove_steps(main_thread, node);

        // 5. Let oldPreviousSibling be node’s previous sibling.
        // NB: The child removed is always the first, so oldPreviousSibling is always null.

        // 6. Let oldNextSibling be node’s next sibling.
        let old_next_sibling = node.next_sibling();

        // 7. Remove node from its parent’s children.
        let roots = subtree_roots_for_removal(node, parent_root, facts);
        links::remove_child_with_subtree_roots(main_thread, parent, node, roots);

        // 8. If node is assigned, then run assign slottables for node’s assigned slot.
        // 9. If parent’s root is a shadow root, and parent is a slot whose assigned nodes is the empty list, then run
        //    signal a slot change for parent.
        // 10. If node has an inclusive descendant that is a slot:
        //     1. Run assign slottables for a tree with parent’s root.
        //     2. Run assign slottables for a tree with node.
        assign_slots_and_finish_unlinking(main_thread, node, parent, parent_root, facts);

        // 11. Let isParentConnected be parent’s connected.
        // 12. If node is custom and isParentConnected is true, then enqueue a custom element callback reaction with
        //     node, callback name "disconnectedCallback", and « ».
        // 13. Run the removing steps with node, true, and parent.
        // 14. For each shadow-including descendant descendant of node, in shadow-including tree order: ...
        run_removing_steps_for_subtree(
            main_thread,
            node,
            parent,
            parent_root,
            facts.was_tracked_by_style_engine,
        );

        // 15. Add transient registered observers given node and parent.
        if !step_15_may_add_observers
            && (parent.document_core().registered_observer_appends() != observer_appends
                || dom_tree_version(parent) != parent_tree_version)
        {
            step_15_may_add_observers = may_add_transient_registered_observers(parent);
        }
        if step_15_may_add_observers {
            add_transient_registered_observers(main_thread, node, parent);
        }

        // 16. If suppressObservers is false, then queue a tree mutation record for parent with « », « node »,
        //     oldPreviousSibling, and oldNextSibling.
        if !suppress_observers {
            queue_a_tree_mutation_record(main_thread, parent, &[], &[node], None, old_next_sibling);
        }

        // 17. Run the children changed steps for parent.
        // NB: Step 17 runs once after the last child has left, see below. The runs in between would only redo work on
        //     children that are about to leave.

        // NB: The removed node heads a tree of its own again, see remove().
        bump_dom_tree_version(main_thread, node);

        // NB: Where parent's tree is one whose root is an element, it shares its versions with that of node.
        observer_appends = parent.document_core().registered_observer_appends();
        parent_tree_version = dom_tree_version(parent);
    }

    // 17. Run the children changed steps for parent.
    hooks::end_removing_all_children(main_thread, parent);

    bump_dom_tree_version(main_thread, parent);
}

/// Which nodes of the subtree of `node`, which is about to leave the children of a parent whose root is `parent_root`,
/// with `facts`, take `node` as their root as it is unlinked.
///
/// OPTIMIZATION: The walk that disconnects a subtree that leaves a connected tree visits every node of it, and gives
///               each its new root on the way, see run_removing_steps_for_subtree(), where nothing reads the root of a
///               node below `node` before the walk. Nothing runs between the two where the steps between them do
///               nothing: where parent's root is no shadow root, `node` is assigned to no slot, and the callback after
///               unlinking has nothing to do, see assign_slots_and_finish_unlinking().
#[inline(always)]
fn subtree_roots_for_removal(node: NodeRef, parent_root: NodeRef, facts: RemovalFacts) -> SubtreeRoots {
    if parent_root.is_connected()
        && !parent_root.is_shadow_root()
        && node.assigned_slot().is_none()
        && after_removal_unlink_does_nothing(node, facts)
    {
        return SubtreeRoots::RootOnly;
    }
    SubtreeRoots::All
}

/// Steps 8 to 10 of removing `node`, which has just left the children of `parent`, whose root is `parent_root`. Then
/// the C++ steps that come after them, which the callback runs where `facts` and the cores say they do something.
/// https://dom.spec.whatwg.org/#concept-node-remove
#[inline(always)]
fn assign_slots_and_finish_unlinking(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    parent: NodeRef,
    parent_root: NodeRef,
    facts: RemovalFacts,
) {
    // NB: The chain :focus-within leaves starts at the slot an element was assigned to, which nothing can tell once
    //     the slottables are assigned.
    let old_assigned_slot = node.assigned_slot();
    assign_slots_after_unlinking(main_thread, node, parent, parent_root);
    // OPTIMIZATION: The cores and the facts tell when the callback has nothing to do, see steps.rs.
    if !after_removal_unlink_does_nothing(node, facts) {
        hooks::after_removal_unlink(main_thread, node, parent, old_assigned_slot, facts);
    }
}

/// https://dom.spec.whatwg.org/#concept-node-pre-remove
///
/// Answers false where it would throw a "NotFoundError" DOMException.
pub(super) fn pre_remove(main_thread: &mut MainThread<'_>, child: NodeRef, parent: NodeRef) -> bool {
    // To pre-remove a node child from a node parent:

    // 1. If child’s parent is not parent, then throw a "NotFoundError" DOMException.
    if child.parent() != Some(parent) {
        return false;
    }

    // 2. Remove child.
    remove(main_thread, child, false);

    // 3. Return child.
    true
}

/// The steps of removing `node`, which has left `parent`'s children, that run the removing steps for it and its
/// shadow-including descendants and enqueue their "disconnectedCallback" reactions.
/// https://dom.spec.whatwg.org/#concept-node-remove
#[inline]
fn run_removing_steps_for_subtree(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    parent: NodeRef,
    parent_root: NodeRef,
    was_tracked_by_style_engine: bool,
) {
    // 11. Let isParentConnected be parent’s connected.
    // 12. If node is custom and isParentConnected is true, then enqueue a custom element callback reaction with node,
    //     callback name "disconnectedCallback", and « ».
    // 13. Run the removing steps with node, true, and parent.
    // AD-HOC: The removing steps run first, and isParentConnected is read after them. The same goes for each
    //         descendant below, whose removing steps run before its reaction is enqueued.
    // OPTIMIZATION: The cores tell which nodes of a subtree the style engine did not track the removing steps have
    //               nothing to do for, and which character data and doctypes they have nothing to do for in any
    //               subtree, see steps.rs. Neither is such a node custom with a connected parent.
    let steps_may_do_something = |node, facts: &RemovalSubtreeFacts| {
        (was_tracked_by_style_engine || !removing_steps_do_nothing(node, facts))
            && !character_data_removing_steps_do_nothing(node, facts)
    };
    // NB: A subtree that leaves a connected tree becomes disconnected as a whole, and the elements with IDs in it
    //     leave the tree's map of elements by ID, see id_map.rs. Both happen for all of its nodes before any removing
    //     steps run, since those can ask about nodes that come later in the subtree.
    if parent_root.is_connected() {
        let (old_root, root) = (parent_root.pointer(), node.pointer());
        for_each_shadow_including_inclusive_descendant(node, &mut |inclusive_descendant| {
            // NB: The nodes below node take node as their root here where unlinking left them their old one, see
            //     subtree_roots_for_removal().
            links::settle_root(inclusive_descendant, old_root, root);
            inclusive_descendant.core().set_is_connected(false);
            id_map::element_disconnected(main_thread, inclusive_descendant, parent_root);
        });
    }
    // OPTIMIZATION: Read the parent's connectivity and document only for nodes that need them. Of the facts
    //               about the parent, only its inertness takes a walk. Cache it between calls into C++, which
    //               can change it.
    let mut facts = RemovalSubtreeFacts::of(parent, parent_root);
    if steps_may_do_something(node, &facts) {
        hooks::run_removing_steps(
            main_thread,
            node,
            IsSubtreeRoot::Yes,
            parent,
            parent_root,
            was_tracked_by_style_engine,
        );
        // NB: For node, isParentConnected is read after its removing steps.
        enqueue_disconnected_callback_reaction(main_thread, node, parent.is_connected());
        facts.forget_inertness();
    }
    let is_parent_connected = parent.is_connected();

    // 14. For each shadow-including descendant descendant of node, in shadow-including tree order:
    //     1. If descendant is custom and isParentConnected is true, then enqueue a custom element callback reaction
    //        with descendant, callback name "disconnectedCallback", and « ».
    //     2. Run the removing steps with descendant, false, and parent.
    for_each_shadow_including_descendant(node, &mut |descendant| {
        if !steps_may_do_something(descendant, &facts) {
            return;
        }
        hooks::run_removing_steps(
            main_thread,
            descendant,
            IsSubtreeRoot::No,
            parent,
            parent_root,
            was_tracked_by_style_engine,
        );
        enqueue_disconnected_callback_reaction(main_thread, descendant, is_parent_connected);
        facts.forget_inertness();
    });
}

/// Enqueues a custom element callback reaction with `node`, callback name "disconnectedCallback", and « », if `node` is
/// custom and `is_parent_connected` is true.
fn enqueue_disconnected_callback_reaction(main_thread: &mut MainThread<'_>, node: NodeRef, is_parent_connected: bool) {
    if is_parent_connected && is_custom(node) {
        enqueue_a_custom_element_callback_reaction(main_thread, node, LifecycleCallback::DisconnectedCallback);
    }
}

/// Removes `node` from its parent, for DOM::Node.
///
/// # Safety
///
/// `node` must be a live node that has a parent, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_remove(node: &NodeCell, suppress_observers: bool) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, node) = unsafe { main_thread_and_node(node) };
    remove(&mut main_thread, node, suppress_observers);
}

/// Removes all of `parent`'s children, for DOM::Node.
///
/// # Safety
///
/// `parent` must be a live node, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_remove_all_children(parent: &NodeCell, suppress_observers: bool) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, parent) = unsafe { main_thread_and_node(parent) };
    remove_all_children(&mut main_thread, parent, suppress_observers);
}

/// Pre-removes `child` from `parent`, for DOM::Node, and answers false where that throws a "NotFoundError"
/// DOMException.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_pre_remove(parent: &NodeCell, child: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let reference = |cell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let (parent, child) = (reference(parent), reference(child));
    pre_remove(&mut main_thread, child, parent)
}
