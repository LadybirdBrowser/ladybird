/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Removing a node from its parent.
//! https://dom.spec.whatwg.org/#concept-node-remove

use super::element::is_custom;
use super::element_steps::ChildrenChangeKind;
use super::element_steps::run_children_changed_steps;
use super::element_steps::run_removing_steps;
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
use super::node_ref::RawNodeRef;
use super::range::live_range_pre_remove_steps;
use super::range::live_range_pre_remove_steps_for_all_children;
use super::slots::assign_slots_after_unlinking;
use super::steps::after_removal_unlink_does_nothing;
use super::steps::character_data_removing_steps_do_nothing;
use super::steps::removing_steps_do_nothing;
use super::steps::try_finish_element_removing_steps;
use super::traversal::run_node_iterator_pre_remove_steps;
use super::tree::for_each_shadow_including_descendant;
use super::tree::shadow_including_inclusive_descendants;
use super::tree_version::bump_dom_tree_version;
use super::tree_version::dom_tree_version;
use crate::dom::entry_node::EntryNode;
use crate::html::custom_element_reactions::enqueue_a_custom_element_callback_reaction;
use crate::html::custom_element_registry::LifecycleCallback;
use crate::html::named_properties;
use crate::stage::MainThread;

unsafe extern "C" {
    fn web_dom_element_cancel_css_animations_and_transitions(element: RawNodeRef);
}

/// https://dom.spec.whatwg.org/#concept-node-remove
pub(crate) fn remove(main_thread: &mut MainThread<'_>, node: NodeRef, suppress_observers: bool) {
    // To remove a node node, with an optional boolean suppressObservers (default false):

    // 1. Let parent be node’s parent.
    let parent = node.parent();

    // 2. Assert: parent is non-null.
    let parent = parent.expect("a removed node has a parent");

    hooks::prepare_to_change_children(main_thread, parent);
    hooks::prepare_to_disconnect(main_thread, node);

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

    unlink_and_assign_slots(main_thread, node, parent, parent_root, facts);

    run_removing_steps_for_subtree(
        main_thread,
        node,
        parent,
        parent_root,
        facts.was_tracked_by_style_engine,
        DescendantRemoval::RunSteps,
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
    hooks::tell_pointers_of_removal(main_thread, parent);
    run_children_changed_steps(
        main_thread,
        parent,
        ChildrenChangeKind::Removal,
        Some(node),
        old_previous_sibling,
    );

    bump_dom_tree_version(main_thread, parent);

    // NB: The removed node heads a tree of its own again. Anything cached on it from the last time it did must not
    //     survive the changes made under it while it was part of another tree, which were counted against that tree.
    bump_dom_tree_version(main_thread, node);
}

/// Work to do below each removed child. The child itself runs its usual removing steps.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DescendantRemoval {
    RunSteps,
    /// The subtree has no shadow trees or IDs and the descendant removing steps do nothing.
    /// See `steps::check_for_transfer`.
    DisconnectOnly,
}

/// Removes all of `parent`'s children, in tree order, with `suppress_observers`.
/// https://dom.spec.whatwg.org/#concept-node-remove
pub(crate) fn remove_all_children(main_thread: &mut MainThread<'_>, parent: NodeRef, suppress_observers: bool) {
    remove_all_children_with_steps(main_thread, parent, suppress_observers, DescendantRemoval::RunSteps);
}

pub(super) fn remove_all_children_with_steps(
    main_thread: &mut MainThread<'_>,
    parent: NodeRef,
    suppress_observers: bool,
    descendants: DescendantRemoval,
) {
    // AD-HOC: The remove algorithm for each child in tree order. The steps that concern only the parent run once for
    //         all of the children, as noted under each. Nothing that runs between two removals can run script.

    if parent.first_child().is_none() {
        return;
    }

    hooks::prepare_to_change_children(main_thread, parent);
    hooks::prepare_to_disconnect(main_thread, parent);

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

        unlink_and_assign_slots(main_thread, node, parent, parent_root, facts);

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
            descendants,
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
    hooks::tell_pointers_of_removal(main_thread, parent);
    run_children_changed_steps(main_thread, parent, ChildrenChangeKind::AllChildrenRemoved, None, None);

    bump_dom_tree_version(main_thread, parent);
}

/// Steps 7 to 10 of removing `node` from `parent`, whose root is `parent_root`.
/// https://dom.spec.whatwg.org/#concept-node-remove
#[inline(always)]
fn unlink_and_assign_slots(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    parent: NodeRef,
    parent_root: NodeRef,
    facts: RemovalFacts,
) {
    // NB: The chain :focus-within leaves starts at the slot an element was assigned to, which nothing can tell once
    //     the slottables are assigned.
    let old_assigned_slot = node.assigned_slot();
    let slots_may_change = old_assigned_slot.is_some() || parent_root.is_shadow_root();

    // 7. Remove node from its parent’s children.
    // OPTIMIZATION: The walk disconnecting a subtree gives each descendant its new root, see
    //               run_removing_steps_for_subtree(). Leave that work to the walk when nothing
    //               in between can read the descendants' roots.
    if parent_root.is_connected() && !slots_may_change && after_removal_unlink_does_nothing(node, facts) {
        links::remove_child_with_subtree_roots(main_thread, parent, node, SubtreeRoots::RootOnly);
        return;
    }
    links::remove_child_with_subtree_roots(main_thread, parent, node, SubtreeRoots::All);

    // 8. If node is assigned, then run assign slottables for node’s assigned slot.
    // 9. If parent’s root is a shadow root, and parent is a slot whose assigned nodes is the empty list, then run
    //    signal a slot change for parent.
    // 10. If node has an inclusive descendant that is a slot:
    //     1. Run assign slottables for a tree with parent’s root.
    //     2. Run assign slottables for a tree with node.
    if slots_may_change {
        assign_slots_after_unlinking(main_thread, node, parent, parent_root);
    }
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
    descendants: DescendantRemoval,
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
    let steps_may_do_something = |node| {
        (was_tracked_by_style_engine || !removing_steps_do_nothing(node, parent, parent_root))
            && !character_data_removing_steps_do_nothing(node, parent)
    };
    // NB: A subtree that leaves a connected tree becomes disconnected as a whole, and the elements with IDs in it
    //     leave the tree's map of elements by ID, see id_map.rs. Both happen for all of its nodes before any removing
    //     steps run, since those can ask about nodes that come later in the subtree.
    if parent_root.is_connected() {
        let (old_root, root) = (parent_root.pointer(), node.pointer());
        // NB: The nodes below node take node as their root here where unlinking left them their old one, see
        //     unlink_and_assign_slots().
        match descendants {
            DescendantRemoval::DisconnectOnly => {
                for descendant in node.inclusive_descendants() {
                    descendant.core().set_root(root);
                    descendant.core().set_is_connected(false);
                }
            }
            DescendantRemoval::RunSteps => {
                for descendant in shadow_including_inclusive_descendants(node) {
                    links::settle_root(descendant, old_root, root);
                    descendant.core().set_is_connected(false);
                    if descendant.is_element() {
                        id_map::element_disconnected(main_thread, descendant, parent_root);
                        named_properties::element_disconnected(main_thread, descendant);
                    }
                }
            }
        }
    }
    if steps_may_do_something(node)
        && (!parent_root.is_connected()
            || !try_finish_element_removing_steps(main_thread, node, parent, IsSubtreeRoot::Yes))
    {
        cancel_animations_and_run_removing_steps(
            main_thread,
            node,
            IsSubtreeRoot::Yes,
            parent,
            parent_root,
            was_tracked_by_style_engine,
        );
        // NB: For node, isParentConnected is read after its removing steps.
        enqueue_disconnected_callback_reaction(main_thread, node, parent.is_connected());
    }
    // OPTIMIZATION: The transfer checked these steps already. Only the root checks for pointer lock.
    if descendants == DescendantRemoval::DisconnectOnly {
        return;
    }
    let is_parent_connected = parent.is_connected();

    // 14. For each shadow-including descendant descendant of node, in shadow-including tree order:
    //     1. If descendant is custom and isParentConnected is true, then enqueue a custom element callback reaction
    //        with descendant, callback name "disconnectedCallback", and « ».
    //     2. Run the removing steps with descendant, false, and parent.
    for_each_shadow_including_descendant(node, &mut |descendant| {
        if !steps_may_do_something(descendant)
            || try_finish_element_removing_steps(main_thread, descendant, parent, IsSubtreeRoot::No)
        {
            return;
        }
        cancel_animations_and_run_removing_steps(
            main_thread,
            descendant,
            IsSubtreeRoot::No,
            parent,
            parent_root,
            was_tracked_by_style_engine,
        );
        enqueue_disconnected_callback_reaction(main_thread, descendant, is_parent_connected);
    });
}

/// Runs the removing steps with `node`, after cancelling the CSS animations and transitions of a tracked element.
///
/// Can run script, allocate and change the tree.
fn cancel_animations_and_run_removing_steps(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    parent: NodeRef,
    parent_root: NodeRef,
    was_tracked_by_style_engine: bool,
) {
    // OPTIMIZATION: An element whose animations were never created has none to cancel.
    if was_tracked_by_style_engine
        // SAFETY: The node is live, and its prefix does not change during the call.
        && node.element_prefix().is_some_and(|prefix| unsafe { prefix.has_animations() })
    {
        // SAFETY: The element is live.
        unsafe { web_dom_element_cancel_css_animations_and_transitions(node) };
    }
    run_removing_steps(main_thread, node, is_subtree_root, parent, parent_root);
}

/// Enqueues a custom element callback reaction with `node`, callback name "disconnectedCallback", and « », if `node` is
/// custom and `is_parent_connected` is true.
fn enqueue_disconnected_callback_reaction(main_thread: &mut MainThread<'_>, node: NodeRef, is_parent_connected: bool) {
    if is_parent_connected && is_custom(node) {
        enqueue_a_custom_element_callback_reaction(main_thread, node, LifecycleCallback::DisconnectedCallback);
    }
}

/// Removes `node` from its parent, for DOM::Node.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_remove(node: EntryNode<'_>, suppress_observers: bool) {
    let (mut main_thread, node) = node.enter();
    remove(&mut main_thread, node, suppress_observers);
}

/// Removes all of `parent`'s children, for DOM::Node.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_remove_all_children(parent: EntryNode<'_>, suppress_observers: bool) {
    let (mut main_thread, parent) = parent.enter();
    remove_all_children(&mut main_thread, parent, suppress_observers);
}

/// Pre-removes `child` from `parent`, for DOM::Node, and answers false where that throws a "NotFoundError"
/// DOMException.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_pre_remove(parent: EntryNode<'_>, child: &NodeCell) -> bool {
    let (mut main_thread, parent) = parent.enter();
    let child = NodeRef::from_cell(child, &main_thread);
    pre_remove(&mut main_thread, child, parent)
}
