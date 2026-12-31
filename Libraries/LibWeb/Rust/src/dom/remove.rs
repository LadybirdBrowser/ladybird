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
use super::id_map;
use super::layout_invalidation::LayoutTreeUpdateReason;
use super::layout_invalidation::contributes_to_layout_tree;
use super::layout_invalidation::set_needs_layout_tree_update;
use super::links;
use super::links::SubtreeRoots;
use super::list_item_renumbering;
use super::mutation_observers::add_transient_registered_observers;
use super::mutation_observers::may_add_transient_registered_observers;
use super::mutation_observers::queue_a_tree_mutation_record;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT;
use super::node_ref::NodeRef;
use super::range::live_range_pre_remove_steps;
use super::range::live_range_pre_remove_steps_for_all_children;
use super::rooted_nodes::RootedNodes;
use super::rooted_nodes::with_rooted_nodes;
use super::slots::assign_slots_after_unlinking;
use super::steps::character_data_removing_steps_do_nothing;
use super::steps::element_has_list_owner;
use super::steps::removing_steps_do_nothing;
use super::steps::try_finish_element_removing_steps;
use super::traversal::run_node_iterator_pre_remove_steps;
use super::tree::for_each_shadow_including_descendant;
use super::tree::shadow_including_inclusive_descendants;
use super::tree_version::bump_dom_tree_version;
use crate::animations::animatable::cancel_css_animations_and_transitions;
use crate::css::state_invalidation::invalidate_after_form_control_left;
use crate::css::state_invalidation::invalidate_after_subtree_holding_a_state_source_left;
use crate::css::state_invalidation::subtree_holds_focus_within_source;
use crate::css::style::departure_walk::record_first_children_disconnecting;
use crate::css::style::departure_walk::record_root_disconnecting;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::css::style::tree::StyleNodeID;
use crate::dom::entry_node::EntryNode;
use crate::editing::algorithms::is_text;
use crate::html::custom_element_reactions::enqueue_a_custom_element_callback_reaction;
use crate::html::custom_element_registry::LifecycleCallback;
use crate::html::focus::focused_area;
use crate::html::named_properties;
use crate::layout::layout_changes::queue_detach_for_removal;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;

/// https://dom.spec.whatwg.org/#concept-node-remove
pub(crate) fn remove(main_thread: &mut MayRunScript<'_>, node: NodeRef, suppress_observers: bool) {
    // To remove a node node, with an optional boolean suppressObservers (default false):

    // 1. Let parent be node’s parent.
    // 2. Assert: parent is non-null.
    // NB: The parent is the one that node has once everything that can run script before the change has run.
    assert!(node.parent().is_some(), "a removed node has a parent");
    while let Some(parent) = node.parent() {
        if remove_from(main_thread, node, parent, suppress_observers) {
            return;
        }
    }
}

/// Removes `node` from `parent`, its parent, and answers whether it did: script that runs before the removal can put
/// `node` somewhere else, where it stays.
/// https://dom.spec.whatwg.org/#concept-node-remove
pub(super) fn remove_from(
    main_thread: &mut MayRunScript<'_>,
    node: NodeRef,
    parent: NodeRef,
    suppress_observers: bool,
) -> bool {
    prepare_to_remove(main_thread, node, parent);
    if node.parent() != Some(parent) {
        return false;
    }

    let (old_previous_sibling, old_next_sibling) = main_thread.change_tree(|tree| {
        let facts = prepare_removal(tree, node, parent, None);

        // 3. Run the live range pre-remove steps, given node.
        live_range_pre_remove_steps(tree, node);

        // 4. For each NodeIterator object iterator whose root’s node document is node’s node document: run the
        //    NodeIterator pre-remove steps given node and iterator.
        run_node_iterator_pre_remove_steps(tree, node);

        // 5. Let oldPreviousSibling be node’s previous sibling.
        let old_previous_sibling = node.previous_sibling();

        // 6. Let oldNextSibling be node’s next sibling.
        let old_next_sibling = node.next_sibling();

        let parent_root = parent.root();

        unlink_and_assign_slots(tree, node, parent, parent_root, facts);

        run_removing_steps_for_subtree(
            tree,
            node,
            parent,
            parent_root,
            facts.was_tracked_by_style_engine,
            DescendantRemoval::RunSteps,
        );

        bump_dom_tree_version(tree, parent);

        // NB: The removed node heads a tree of its own again. Anything cached on it from the last time it did must not
        //     survive the changes made under it while it was part of another tree, which were counted against that tree.
        bump_dom_tree_version(tree, node);

        (old_previous_sibling, old_next_sibling)
    });

    // NB: The removing steps that can run script have run by now, so these find what it did, as they would in the spec.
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
    true
}

/// Runs what can run script and has to run before `node` leaves `parent`, its parent. Script can also move `node`.
fn prepare_to_remove(main_thread: &mut MayRunScript<'_>, node: NodeRef, parent: NodeRef) {
    // NB: A view transition ends as the document element it originates from leaves.
    if parent.is_document() && node.is_element() {
        hooks::document_element_leaves(main_thread, parent);
    }

    hooks::prepare_to_change_children(main_thread, parent);
    hooks::prepare_to_disconnect(main_thread, node);
    notify_editing_history_and_flush_deferred_style_change_event(main_thread, node.document());
}

/// Tells the editing history of `document` that the DOM is about to change, and updates style where a geometry read put
/// that off, as this is the last point at which style from before the change can be computed.
fn notify_editing_history_and_flush_deferred_style_change_event(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    if hooks::notify_editing_history_and_check_deferred_style_change_event(document) {
        flush_deferred_style_change_event(main_thread, document);
    }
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
pub(crate) fn remove_all_children(main_thread: &mut MayRunScript<'_>, parent: NodeRef, suppress_observers: bool) {
    remove_all_children_with_steps(main_thread, parent, suppress_observers, DescendantRemoval::RunSteps);
}

pub(super) fn remove_all_children_with_steps(
    main_thread: &mut MayRunScript<'_>,
    parent: NodeRef,
    suppress_observers: bool,
    descendants: DescendantRemoval,
) {
    // AD-HOC: The remove algorithm for each child in tree order. The steps that concern only the parent run once for
    //         all of the children, as noted under each. The change ends early where a child that has left owes steps,
    //         and goes on with the children that there are once those have run.

    if parent.first_child().is_none() {
        return;
    }
    while parent.first_child().is_some() {
        // NB: A view transition ends as the document element it originates from leaves.
        if parent.is_document() {
            hooks::document_element_leaves(main_thread, parent);
        }

        hooks::prepare_to_change_children(main_thread, parent);
        hooks::prepare_to_disconnect(main_thread, parent);
        notify_editing_history_and_flush_deferred_style_change_event(main_thread, parent.document());

        // NB: Script that ran above can have removed the children, and then the change is empty.
        let removed_last = main_thread
            .change_tree(|tree| remove_children_until_steps_are_owed(tree, parent, suppress_observers, descendants));

        if let Some((node, old_next_sibling)) = removed_last {
            // NB: Steps 15 and 16 for the child whose steps were owed, see remove_from().
            add_transient_registered_observers(main_thread, node, parent);
            if !suppress_observers {
                queue_a_tree_mutation_record(main_thread, parent, &[], &[node], None, old_next_sibling);
            }
        }
    }

    // 17. Run the children changed steps for parent.
    hooks::tell_pointers_of_removal(main_thread, parent);
    run_children_changed_steps(main_thread, parent, ChildrenChangeKind::AllChildrenRemoved, None, None);
}

/// Removes the children of `parent` in tree order, up to the first whose removal owes steps, which can run script. Answers
/// that child and the sibling that was next to it, for steps 15 and 16, which come after the steps that are owed.
/// https://dom.spec.whatwg.org/#concept-node-remove
fn remove_children_until_steps_are_owed(
    tree: &mut TreeChange<'_, '_>,
    parent: NodeRef,
    suppress_observers: bool,
    descendants: DescendantRemoval,
) -> Option<(NodeRef, Option<NodeRef>)> {
    let mut children_removal = begin_removing_all_children(parent);
    let parent_root = parent.root();

    // 3. Run the live range pre-remove steps, given node.
    // NB: Run once for all of the children before any is removed. Each child is the first child when its turn comes,
    //     and the steps for every child together leave each boundary point that was in a child or on parent at
    //     (parent, 0).
    live_range_pre_remove_steps_for_all_children(tree, parent);

    // OPTIMIZATION: Whether step 15 may add a transient registered observer depends on the registered observers of
    //               parent's inclusive ancestors alone, the same for every child, and step 15 adds observers only to
    //               the removed child, which is no inclusive ancestor of parent. So it is worked out once for all of
    //               them.
    let step_15_may_add_observers = may_add_transient_registered_observers(parent);

    while let Some(node) = parent.first_child() {
        // 1. Let parent be node’s parent.
        // 2. Assert: parent is non-null.
        // NB: The parent is the parent of every child removed here.

        let facts = prepare_removal(tree, node, parent, Some(&mut children_removal));

        // 4. For each NodeIterator object iterator whose root’s node document is node’s node document: run the
        //    NodeIterator pre-remove steps given node and iterator.
        run_node_iterator_pre_remove_steps(tree, node);

        // 5. Let oldPreviousSibling be node’s previous sibling.
        // NB: The child removed is always the first, so oldPreviousSibling is always null.

        // 6. Let oldNextSibling be node’s next sibling.
        let old_next_sibling = node.next_sibling();

        unlink_and_assign_slots(tree, node, parent, parent_root, facts);

        // 11. Let isParentConnected be parent’s connected.
        // 12. If node is custom and isParentConnected is true, then enqueue a custom element callback reaction with
        //     node, callback name "disconnectedCallback", and « ».
        // 13. Run the removing steps with node, true, and parent.
        // 14. For each shadow-including descendant descendant of node, in shadow-including tree order: ...
        run_removing_steps_for_subtree(
            tree,
            node,
            parent,
            parent_root,
            facts.was_tracked_by_style_engine,
            descendants,
        );

        // NB: The removed node heads a tree of its own again, see remove_from().
        bump_dom_tree_version(tree, node);

        // NB: Children that layout and the style engine think have left must have done so before script can run.
        if tree.owes_steps() && children_removal.children_already_reported == 0 {
            bump_dom_tree_version(tree, parent);
            return Some((node, old_next_sibling));
        }

        // 15. Add transient registered observers given node and parent.
        if step_15_may_add_observers {
            add_transient_registered_observers(tree, node, parent);
        }

        // 16. If suppressObservers is false, then queue a tree mutation record for parent with « », « node »,
        //     oldPreviousSibling, and oldNextSibling.
        if !suppress_observers {
            queue_a_tree_mutation_record(tree, parent, &[], &[node], None, old_next_sibling);
        }

        // 17. Run the children changed steps for parent.
        // NB: Step 17 runs once after the last child has left, see below. The runs in between would only redo work
        //     on children that are about to leave.
    }

    bump_dom_tree_version(tree, parent);
    None
}

/// What the steps of removing a node found before it left its parent's children, which the steps after need.
#[derive(Clone, Copy)]
struct RemovalFacts {
    was_tracked_by_style_engine: bool,
    /// Whether the subtree holds the focused area of the document.
    holds_a_propagating_state_source: bool,
}

/// What removing all children of a parent keeps across the removals.
struct ChildrenRemoval {
    /// Whether some child holds the focused area of the document.
    a_child_holds_a_propagating_state_source: bool,
    /// Whether a removed child has scheduled the renumbering of the list that every child shares.
    list_owner_renumber_scheduled: bool,
    /// How many of the next children to leave have had their removal reported already.
    children_already_reported: usize,
}

fn holds_a_propagating_state_source(node: NodeRef) -> bool {
    focused_area(node.document()).is_some_and(|source| subtree_holds_focus_within_source(node, source))
}

/// The steps of removing all children of `parent` that run once, before the first child is removed.
fn begin_removing_all_children(parent: NodeRef) -> ChildrenRemoval {
    let document = parent.document();
    ChildrenRemoval {
        // OPTIMIZATION: The focused area of the document is connected.
        a_child_holds_a_propagating_state_source: parent.is_connected()
            && focused_area(document) != Some(parent)
            && holds_a_propagating_state_source(parent),
        list_owner_renumber_scheduled: false,
        children_already_reported: 0,
    }
}

/// The steps of removing `node` from `parent` that come before step 3. `children_removal` is for removing all children.
#[inline(always)]
fn prepare_removal(
    tree: &mut TreeChange<'_, '_>,
    node: NodeRef,
    parent: NodeRef,
    children_removal: Option<&mut ChildrenRemoval>,
) -> RemovalFacts {
    // OPTIMIZATION: The rest is for a connected node, or schedules the renumbering of the list of an element's list
    //               owner, which an element without one has none of.
    if !node.is_connected() && !element_has_list_owner(node) {
        return RemovalFacts {
            was_tracked_by_style_engine: false,
            holds_a_propagating_state_source: false,
        };
    }
    prepare_removal_of_connected_node_or_list_content(tree, node, parent, children_removal)
}

fn prepare_removal_of_connected_node_or_list_content(
    tree: &mut TreeChange<'_, '_>,
    node: NodeRef,
    parent: NodeRef,
    children_removal: Option<&mut ChildrenRemoval>,
) -> RemovalFacts {
    let was_tracked_by_style_engine = node.is_tracked_by_style_engine();
    if node.is_connected() {
        hooks::keyboard_scroll_dom_tree_changed(tree, node);
    }

    let Some(children_removal) = children_removal else {
        list_item_renumbering::schedule_for_removal(tree, node);
        let facts = RemovalFacts {
            was_tracked_by_style_engine,
            holds_a_propagating_state_source: holds_a_propagating_state_source(node),
        };
        if was_tracked_by_style_engine {
            report_removal(tree, node, parent);
        }
        return facts;
    };

    // NB: Every child has the same list owner, so the first child that renumbers it answers for all of them.
    //     The children of a shadow host are in the lists of the slots they are assigned to, which can differ.
    if !children_removal.list_owner_renumber_scheduled {
        let renumbered = list_item_renumbering::schedule_for_removal(tree, node);
        children_removal.list_owner_renumber_scheduled = renumbered && parent.shadow_root().is_none();
    }
    let facts = RemovalFacts {
        was_tracked_by_style_engine,
        holds_a_propagating_state_source: children_removal.a_child_holds_a_propagating_state_source
            && holds_a_propagating_state_source(node),
    };

    // NB: Where all children are removed, a child's turn can report the removal of a run of children from it on,
    //     see report_removal_of_children().
    if children_removal.children_already_reported == 0
        && was_tracked_by_style_engine
        && removal_of_all_children_can_be_reported_at_once(parent)
    {
        children_removal.children_already_reported = report_removal_of_children(tree, parent);
    }
    if children_removal.children_already_reported > 0 {
        children_removal.children_already_reported -= 1;
    } else if was_tracked_by_style_engine {
        report_removal(tree, node, parent);
    }
    facts
}

/// Detaches the layout nodes of `nodes`, which are about to leave `document`.
// NB: The layout nodes a removal leaves for the parent's rebuild stop being the removed nodes' layout nodes once the
//     style engine retires their StyleNodeIDs, so anything the removal does to them has to happen before. The detach
//     pins the style record of each box the rebuild still reads and frees the boxes of synthetic pseudo-elements.
fn detach_layout_nodes(document: NodeRef, nodes: &[NodeRef]) {
    let Some(host) = document.document_core().style_engine_host() else {
        return;
    };
    // NB: The nodes' boxes, their pseudo-elements' and their top layer placements, are found by the nodes'
    //     StyleNodeIDs. No other node of a subtree has a box.
    let style_nodes = nodes
        .iter()
        .filter(|node| node.is_element() || is_text(**node))
        .filter_map(|node| node.style_node_id())
        .map(StyleNodeID::raw)
        .collect();
    queue_detach_for_removal(host, style_nodes);
}

/// Detaches the layout nodes of `root` and its shadow-including descendants, which are about to leave the tree.
pub(super) fn detach_remaining_layout_nodes(main_thread: &mut MainThread<'_>, root: NodeRef) {
    with_rooted_nodes(main_thread, |_, nodes| {
        push_nodes_to_report(root, nodes);
        detach_layout_nodes(root.document(), nodes.as_slice());
    });
}

/// Pushes `root` and those of its shadow-including descendants whose removal layout and the style engine hear of.
// NB: The layout detach and style departure walks only use nodes with a style identity, elements whose
//     children are waiting to arrive, and shadow roots. Keep each subtree root as well since removing it
//     can change the parent's emptiness or the document's hovered element.
fn push_nodes_to_report(root: NodeRef, nodes: &mut RootedNodes<'_>) {
    for node in shadow_including_inclusive_descendants(root) {
        if node == root || descendant_needs_removal_report(node) {
            nodes.push(node);
        }
    }
}

fn descendant_needs_removal_report(node: NodeRef) -> bool {
    node.style_node_id().is_some() || node.cpp_flags().has(CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT) || node.is_shadow_root()
}

/// Reports the removal of `node`, which the style engine tracks, from `parent` to layout and the style engine.
fn report_removal(tree: &mut TreeChange<'_, '_>, node: NodeRef, parent: NodeRef) {
    // Layout goes first, while the removed nodes still have the StyleNodeIDs the style engine retires.
    update_layout_tree_for_removal(tree, node, parent);

    // NB: The style engine hears of the removal here rather than in the removing steps, because its tree delta carries
    //     the old relations and this is the last point at which they are still readable. A text or
    //     comment node leaving can leave its parent empty, which the recording also records.
    // OPTIMIZATION: A node without a subtree is the only one to report.
    if node.first_child().is_none() && node.shadow_root().is_none() {
        detach_layout_nodes(node.document(), &[node]);
        record_root_disconnecting(tree, node, &[node]);
        return;
    }
    // OPTIMIZATION: One walk of the subtree gathers its nodes for both. Nothing that runs before the style engine
    //               hears of the last of them changes the subtree.
    with_rooted_nodes(tree, |tree, nodes| {
        push_nodes_to_report(node, nodes);
        detach_layout_nodes(node.document(), nodes.as_slice());
        record_root_disconnecting(tree, node, nodes.as_slice());
    });
}

fn update_layout_tree_for_removal(tree: &mut TreeChange<'_, '_>, node: NodeRef, parent: NodeRef) {
    // A display: contents element has no principal layout node of its own, but removing it also removes
    // all of its children's boxes from the parent's layout subtree.
    if !contributes_to_layout_tree(tree, node) {
        return;
    }

    // The box leaves the child list of the box its flat-tree parent lays it out in, which the layout tree build plans
    // again: a slotted node's is the slot's, whose own box, or that of its nearest ancestor with one, holds it.
    if let Some(slot) = node.assigned_slot() {
        set_needs_layout_tree_update(tree, slot, LayoutTreeUpdateReason::NodeRemove);
    }
    set_needs_layout_tree_update(tree, parent, LayoutTreeUpdateReason::NodeRemove);
}

/// Whether the removal of all children of `parent` can be reported at once, before the first child leaves.
// NB: Assigning slots as one child leaves can move where another stands in the flat tree.
fn removal_of_all_children_can_be_reported_at_once(parent: NodeRef) -> bool {
    !parent.root().is_shadow_root() && parent.shadow_root().is_none()
}

/// Reports the removal of a run of the children of `parent`, from the first on, and answers how many children it has.
// OPTIMIZATION: This reports what report_removal() does for each child, with one walk for the whole run. The removing
//               steps of a navigable container, an option and a selectedcontent can run script, or decide what the
//               steps of the next one find, so the run ends with the first child that holds one.
fn report_removal_of_children(tree: &mut TreeChange<'_, '_>, parent: NodeRef) -> usize {
    with_rooted_nodes(tree, |tree, nodes| {
        let mut a_child_contributes_to_layout_tree = false;
        let mut child_count = 0;
        for child in parent.children() {
            child_count += 1;
            a_child_contributes_to_layout_tree =
                a_child_contributes_to_layout_tree || contributes_to_layout_tree(tree, child);
            let mut has_steps_that_can_run_script = false;
            for node in shadow_including_inclusive_descendants(child) {
                if node == child || descendant_needs_removal_report(node) {
                    nodes.push(node);
                }
                has_steps_that_can_run_script = has_steps_that_can_run_script
                    || node.class_id().is_a(NodeClassId::NavigableContainer)
                    || node.class_id() == NodeClassId::HTMLOptionElement
                    || node.class_id() == NodeClassId::HTMLSelectedContentElement;
            }
            if has_steps_that_can_run_script {
                break;
            }
        }

        // NB: No child is assigned to a slot, so each child's box leaves the child list of the parent's.
        if a_child_contributes_to_layout_tree {
            set_needs_layout_tree_update(tree, parent, LayoutTreeUpdateReason::NodeRemove);
        }

        // Layout goes first, while the removed nodes still have the StyleNodeIDs the style engine retires.
        detach_layout_nodes(parent.document(), nodes.as_slice());
        record_first_children_disconnecting(tree, parent, nodes.as_slice());
        child_count
    })
}

/// Steps 7 to 10 of removing `node` from `parent`, whose root is `parent_root`.
/// https://dom.spec.whatwg.org/#concept-node-remove
#[inline(always)]
fn unlink_and_assign_slots(
    tree: &mut TreeChange<'_, '_>,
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
    if parent_root.is_connected() && !slots_may_change && !facts.holds_a_propagating_state_source {
        links::remove_child_with_subtree_roots(tree, parent, node, SubtreeRoots::RootOnly);
        return;
    }
    links::remove_child_with_subtree_roots(tree, parent, node, SubtreeRoots::All);

    // 8. If node is assigned, then run assign slottables for node’s assigned slot.
    // 9. If parent’s root is a shadow root, and parent is a slot whose assigned nodes is the empty list, then run
    //    signal a slot change for parent.
    // 10. If node has an inclusive descendant that is a slot:
    //     1. Run assign slottables for a tree with parent’s root.
    //     2. Run assign slottables for a tree with node.
    if slots_may_change {
        assign_slots_after_unlinking(tree, node, parent, parent_root);
    }
    if facts.holds_a_propagating_state_source {
        // The chain that :focus-within leaves starts at the slot that node was assigned to, where it is an element.
        let old_flat_tree_parent = old_assigned_slot.filter(|_| node.is_element()).unwrap_or(parent);

        // NB: The chain is republished before the removing steps clear the focused area.
        invalidate_after_subtree_holding_a_state_source_left(node, old_flat_tree_parent);
    }
}

/// https://dom.spec.whatwg.org/#concept-node-pre-remove
///
/// Answers false where it would throw a "NotFoundError" DOMException.
pub(super) fn pre_remove(main_thread: &mut MayRunScript<'_>, child: NodeRef, parent: NodeRef) -> bool {
    // To pre-remove a node child from a node parent:

    // 1. If child’s parent is not parent, then throw a "NotFoundError" DOMException.
    if child.parent() != Some(parent) {
        return false;
    }

    // 2. Remove child.
    // NB: Where script has moved child by then, it stays where script put it.
    remove_from(main_thread, child, parent, false);

    // 3. Return child.
    true
}

/// The steps of removing `node`, which has left `parent`'s children, that run the removing steps for it and its
/// shadow-including descendants and enqueue their "disconnectedCallback" reactions.
/// https://dom.spec.whatwg.org/#concept-node-remove
#[inline]
fn run_removing_steps_for_subtree(
    tree: &mut TreeChange<'_, '_>,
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
    // OPTIMIZATION: The controls of the subtree all left the same ancestors, which are looked at once for all controls
    //               that leave before any removing steps can look at them.
    let mut form_control_left = false;
    let mut descendant_steps_are_finished = descendants == DescendantRemoval::DisconnectOnly;
    if parent_root.is_connected() {
        let (old_root, root) = (parent_root.pointer(), node.pointer());
        // NB: The nodes below node take node as their root here where unlinking left them their old one, see
        //     unlink_and_assign_slots().
        match descendants {
            DescendantRemoval::DisconnectOnly => {
                for descendant in node.inclusive_descendants() {
                    descendant.core().set_root(tree, root);
                    descendant.core().set_is_connected(false);
                }
            }
            DescendantRemoval::RunSteps => {
                descendant_steps_are_finished = true;
                for descendant in shadow_including_inclusive_descendants(node) {
                    links::settle_root(tree, descendant, old_root, root);
                    descendant.core().set_is_connected(false);
                    if descendant.is_element() {
                        id_map::element_disconnected(tree, descendant, parent_root);
                        named_properties::element_disconnected(tree, descendant);
                    }
                    // OPTIMIZATION: Most descendants have no removing steps besides those finished here, which only
                    //               look at the descendant itself and the document. If that goes for all of them,
                    //               the subtree needs no second walk.
                    descendant_steps_are_finished = descendant_steps_are_finished
                        && (descendant == node
                            || character_data_removing_steps_do_nothing(descendant, parent)
                            || try_finish_element_removing_steps(
                                descendant,
                                IsSubtreeRoot::No,
                                &mut form_control_left,
                            ));
                }
            }
        }
        crate::editing::composition::clear_detached_marked_text(parent.document());
    }
    if steps_may_do_something(node)
        && (!parent_root.is_connected()
            || !try_finish_element_removing_steps(node, IsSubtreeRoot::Yes, &mut form_control_left))
    {
        // NB: The removing steps can look at the form, which must see that the controls so far have left.
        if core::mem::take(&mut form_control_left) {
            invalidate_after_form_control_left(tree, parent);
        }
        cancel_animations_and_run_removing_steps(
            tree,
            node,
            IsSubtreeRoot::Yes,
            parent,
            parent_root,
            was_tracked_by_style_engine,
        );
        // NB: For node, isParentConnected is read after its removing steps.
        enqueue_disconnected_callback_reaction(tree, node, parent.is_connected());
    }
    // OPTIMIZATION: The walk above finished these steps, or the transfer checked them already. Only the root checks for
    //               pointer lock.
    if descendant_steps_are_finished {
        if form_control_left {
            invalidate_after_form_control_left(tree, parent);
        }
        return;
    }
    let is_parent_connected = parent.is_connected();

    // 14. For each shadow-including descendant descendant of node, in shadow-including tree order:
    //     1. If descendant is custom and isParentConnected is true, then enqueue a custom element callback reaction
    //        with descendant, callback name "disconnectedCallback", and « ».
    //     2. Run the removing steps with descendant, false, and parent.
    for_each_shadow_including_descendant(node, &mut |descendant| {
        if !steps_may_do_something(descendant)
            || try_finish_element_removing_steps(descendant, IsSubtreeRoot::No, &mut form_control_left)
        {
            return;
        }
        // NB: The removing steps can look at the form, which must see that the controls so far have left.
        if core::mem::take(&mut form_control_left) {
            invalidate_after_form_control_left(tree, parent);
        }
        cancel_animations_and_run_removing_steps(
            tree,
            descendant,
            IsSubtreeRoot::No,
            parent,
            parent_root,
            was_tracked_by_style_engine,
        );
        enqueue_disconnected_callback_reaction(tree, descendant, is_parent_connected);
    });
    if form_control_left {
        invalidate_after_form_control_left(tree, parent);
    }
}

/// Cancels the CSS animations and transitions of `element`, which has left its tree.
fn cancel_css_animations_and_transitions_of_removed_element(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // NB: Script can have inserted the element again, whose style then decides over them.
    if !element.is_connected() {
        cancel_css_animations_and_transitions(main_thread, element, None);
    }
}

/// Runs the removing steps with `node`, after cancelling the CSS animations and transitions of a tracked element.
///
/// Allocates. What of this can run script is owed.
fn cancel_animations_and_run_removing_steps(
    tree: &mut TreeChange<'_, '_>,
    node: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    parent: NodeRef,
    parent_root: NodeRef,
    was_tracked_by_style_engine: bool,
) {
    // OPTIMIZATION: An element whose animations were never created has none to cancel.
    if was_tracked_by_style_engine && node.is_element() && node.element_animations().is_some() {
        tree.owe(cancel_css_animations_and_transitions_of_removed_element, node);
    }
    run_removing_steps(tree, node, is_subtree_root, parent, parent_root);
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
    let (mut main_thread, node) = node.enter_to_run_script();
    remove(&mut main_thread, node, suppress_observers);
}

/// Pre-removes `child` from `parent`, for DOM::Node, and answers false where that throws a "NotFoundError"
/// DOMException.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_pre_remove(parent: EntryNode<'_>, child: &NodeCell) -> bool {
    let (mut main_thread, parent) = parent.enter_to_run_script();
    let child = NodeRef::from_cell(child, &main_thread);
    pre_remove(&mut main_thread, child, parent)
}
