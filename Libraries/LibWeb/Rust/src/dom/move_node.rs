/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Moving a node into a new parent, which keeps the state that removing and inserting it would lose.
//! https://dom.spec.whatwg.org/#move

use super::document;
use super::editability::is_in_editable_subtree;
use super::element::is_custom;
use super::element::unregister_anchor_names_before_leaving_tree_scope;
use super::element_steps::run_moving_steps;
use super::hooks;
use super::hooks::IsSubtreeRoot;
use super::id_map;
use super::layout_invalidation::LayoutTreeUpdateReason;
use super::layout_invalidation::contributes_to_layout_tree;
use super::layout_invalidation::set_needs_layout_tree_update;
use super::links;
use super::mutation_observers::add_transient_registered_observers;
use super::mutation_observers::queue_a_tree_mutation_record;
use super::node::Node;
use super::node_class::NodeClassId;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::pre_insert::is_character_data;
use super::pre_insert::is_doctype;
use super::pre_insert::is_text;
use super::range::live_range_pre_remove_steps;
use super::range::{ReferenceChildIndex, adjust_live_ranges_for_insertion};
use super::rooted_nodes::RootedNodes;
use super::slots::assign_slots_after_linking;
use super::slots::assign_slots_after_unlinking;
use super::steps::moving_steps_do_nothing;
use super::traversal::run_node_iterator_pre_remove_steps;
use super::tree::for_each_shadow_including_inclusive_descendant;
use super::tree::shadow_including_inclusive_descendants;
use super::tree_version::bump_dom_tree_version;
use crate::css::element_states::element_matches_state;
use crate::css::state_invalidation::{
    invalidate_after_focused_element_keyboard_input_change, invalidate_after_read_write_state_change,
    invalidate_after_subtree_holding_a_state_source_left, invalidate_shadow_host_focus_after_move,
    subtree_holds_focus_within_source,
};
use crate::css::style::departure_walk::record_element_moved;
use crate::css::style::input_types::StateFact;
use crate::css::style::language_inputs::invalidate_style_after_text_change_under;
use crate::css::style::sheet_input::{flush_deferred_style_change_event, take_in_pending_style_arrivals};
use crate::html::custom_element_reactions::enqueue_a_custom_element_callback_reaction;
use crate::html::custom_element_registry::LifecycleCallback;
use crate::html::focus::focused_area;
use crate::html::named_properties;
use crate::html::{keyboard_scroll, media};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;

/// Whether a node can be moved, or else which DOMException to throw and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveValidity {
    Valid,
    /// A "HierarchyRequestError" DOMException: the new parent's shadow-including root is not the node's.
    NotInTheSameShadowIncludingRoot,
    /// A "HierarchyRequestError" DOMException: the node is a host-including inclusive ancestor of the new parent.
    NodeIsAnAncestorOfNewParent,
    /// A "NotFoundError" DOMException: the child is not a child of the new parent.
    ChildIsNotAChildOfNewParent,
    /// A "HierarchyRequestError" DOMException: the new parent cannot hold the node, of its type, there.
    InvalidNodeType,
}

/// Steps 1 to 6 of moving `node` into `new_parent` before `child`, the pre-move validity checks.
/// https://dom.spec.whatwg.org/#move
fn ensure_move_validity<'a>(node: Node<'a>, new_parent: Node<'a>, child: Option<Node<'a>>) -> MoveValidity {
    use MoveValidity::*;

    // 1. If newParent’s shadow-including root is not the same as node’s shadow-including root, then throw a
    //    "HierarchyRequestError" DOMException.
    //    NOTE: This has the side effect of ensuring that a move is only performed if newParent’s connected is node’s
    //          connected.
    if new_parent.shadow_including_root() != node.shadow_including_root() {
        return NotInTheSameShadowIncludingRoot;
    }

    // 2. If node is a host-including inclusive ancestor of newParent, then throw a "HierarchyRequestError"
    //    DOMException.
    if node.is_host_including_inclusive_ancestor_of(new_parent) {
        return NodeIsAnAncestorOfNewParent;
    }

    // 3. If child is non-null and its parent is not newParent, then throw a "NotFoundError" DOMException.
    if let Some(child) = child
        && child.parent() != Some(new_parent)
    {
        return ChildIsNotAChildOfNewParent;
    }

    // 4. If node is not an Element or a CharacterData node, then throw a "HierarchyRequestError" DOMException.
    if !node.is_element() && !is_character_data(node) {
        return InvalidNodeType;
    }

    // 5. If node is a Text node and newParent is a document, then throw a "HierarchyRequestError" DOMException.
    let new_parent_is_a_document = new_parent.node_type() == NodeType::DOCUMENT_NODE;
    if is_text(node) && new_parent_is_a_document {
        return InvalidNodeType;
    }

    // 6. If newParent is a document, node is an Element node, and either newParent has an element child, child is a
    //    doctype, or child is non-null and a doctype is following child then throw a "HierarchyRequestError"
    //    DOMException.
    if new_parent_is_a_document
        && node.is_element()
        && (new_parent.children().any(Node::is_element)
            || child.is_some_and(is_doctype)
            || child.is_some_and(|child| child.following().any(is_doctype)))
    {
        return InvalidNodeType;
    }

    Valid
}

/// The pre-move validity checks of nodes that code which changes the DOM holds.
fn ensure_move_validity_of(
    main_thread: &MainThread<'_>,
    node: NodeRef,
    new_parent: NodeRef,
    child: Option<NodeRef>,
) -> MoveValidity {
    let child = child.as_ref();
    // SAFETY: The nodes are live, and the shared borrow of the main thread token keeps anything from changing the DOM
    //         while the checks read it.
    unsafe {
        ensure_move_validity(
            Node::from_cell(node.cell(), main_thread),
            Node::from_cell(new_parent.cell(), main_thread),
            child.map(|child| Node::from_cell(child.cell(), main_thread)),
        )
    }
}

/// What a move does before `node` leaves `old_parent`. Answers whether the subtree of `node` holds the focused area.
fn begin_move(
    tree: &mut TreeChange<'_, '_>,
    node: NodeRef,
    old_parent: NodeRef,
    old_parent_root: NodeRef,
    new_parent: NodeRef,
) -> bool {
    let document = node.document();
    if node.is_connected() && old_parent != new_parent {
        keyboard_scroll::dom_tree_changed(node);
    }

    // A move keeps the identities in the style engine's tree, so every node on either side of it is named before the
    // move is recorded against them.
    if node.is_connected() {
        take_in_pending_style_arrivals(tree, document);
    }

    let holds_a_propagating_state_source =
        focused_area(document).is_some_and(|source| subtree_holds_focus_within_source(node, source));

    // NOTE: If we did not contribute to the layout tree before, rebuilding it will not create a box after we have been
    //       removed from the DOM.
    // NB: Called during DOM node move, layout is not up to date.
    if old_parent.is_connected() && contributes_to_layout_tree(tree, node) {
        set_needs_layout_tree_update(tree, old_parent, LayoutTreeUpdateReason::NodeRemove);
    }

    // A move into another tree scope keeps the style of the elements it takes along, so nothing unregisters the anchor
    // names they registered in the old scope. The elements of shadow trees inside the moved subtree stay in their own
    // scope. The moving steps register the names in the new scope.
    // NB: A slotted element can also have names in the scope of the shadow tree that it is slotted into, which the move
    //     can take it out of.
    if node.is_connected() && (old_parent_root != new_parent.root() || node.assigned_slot().is_some()) {
        for element in node
            .inclusive_descendants()
            .filter(|descendant| descendant.is_element())
        {
            unregister_anchor_names_before_leaving_tree_scope(tree, element);
        }
    }
    holds_a_propagating_state_source
}

/// https://dom.spec.whatwg.org/#move
///
/// Can run script before and after the move, but not during it.
///
/// `elements` is an empty list, which roots the elements whose `:read-write` state the move can change. Answers which
/// DOMException to throw where the pre-move validity checks throw one.
pub(crate) fn move_node(
    main_thread: &mut MayRunScript<'_>,
    node: NodeRef,
    new_parent: NodeRef,
    child: Option<NodeRef>,
    elements: &mut RootedNodes<'_>,
) -> MoveValidity {
    // To move a node node into a node newParent before null or a node child:

    prepare_to_move(main_thread, node, new_parent);

    let moved = match main_thread.change_tree(|tree| move_node_in_tree(tree, node, new_parent, child, elements)) {
        Ok(moved) => moved,
        Err(validity) => return validity,
    };

    // NB: The moving steps that can run script have run by now, so these find the observers that it registered, as they
    //     would in the spec.
    // 26. Queue a tree mutation record for oldParent with « », « node », oldPreviousSibling, and oldNextSibling.
    queue_a_tree_mutation_record(
        main_thread,
        moved.old_parent,
        &[],
        &[node],
        moved.old_previous_sibling,
        moved.old_next_sibling,
    );

    // 27. Queue a tree mutation record for newParent with « node », « », newPreviousSibling, and child.
    queue_a_tree_mutation_record(main_thread, new_parent, &[node], &[], moved.new_previous_sibling, child);

    MoveValidity::Valid
}

/// Where a node was before it moved, and what it moved behind, for the mutation records of the move.
struct Moved {
    old_parent: NodeRef,
    old_previous_sibling: Option<NodeRef>,
    old_next_sibling: Option<NodeRef>,
    new_previous_sibling: Option<NodeRef>,
}

/// Runs what can run script and has to run before `node` leaves its parent for `new_parent`.
fn prepare_to_move(main_thread: &mut MayRunScript<'_>, node: NodeRef, new_parent: NodeRef) {
    flush_deferred_style_change_event(main_thread, node.document());
    hooks::prepare_to_change_children(main_thread, new_parent);
    hooks::prepare_to_disconnect(main_thread, node);
    let mut prepared_parent = None;
    // NB: Script can move node to another parent, which then has to get ready too.
    while let Some(old_parent) = node.parent().filter(|&parent| Some(parent) != prepared_parent) {
        hooks::prepare_to_change_children(main_thread, old_parent);
        prepared_parent = Some(old_parent);
    }
}

/// The steps of the move, from the pre-move validity checks up to the mutation records, with no script in between.
/// https://dom.spec.whatwg.org/#move
fn move_node_in_tree(
    tree: &mut TreeChange<'_, '_>,
    node: NodeRef,
    new_parent: NodeRef,
    child: Option<NodeRef>,
    elements: &mut RootedNodes<'_>,
) -> Result<Moved, MoveValidity> {
    // 1. ... 6.
    let validity = ensure_move_validity_of(tree, node, new_parent, child);
    if validity != MoveValidity::Valid {
        return Err(validity);
    }

    // 7. Let oldParent be node’s parent.
    let old_parent = node.parent();

    // 8. Assert: oldParent is non-null.
    let old_parent = old_parent.expect("a moved node has a parent");

    let old_parent_root = old_parent.root();

    let holds_a_propagating_state_source = begin_move(tree, node, old_parent, old_parent_root, new_parent);
    // NB: The list roots the elements, as script that runs after the change can take them out of the tree.
    if is_in_editable_subtree(tree, old_parent) != is_in_editable_subtree(tree, new_parent) {
        for element in node
            .inclusive_descendants()
            .filter(|descendant| descendant.is_element())
        {
            elements.push(element);
        }
    }
    let previous_read_write_states: Vec<bool> = elements
        .as_slice()
        .iter()
        .map(|&element| element_matches_state(tree, element, StateFact::ReadWrite))
        .collect();
    let old_previous_element_sibling = node.previous_element_sibling();
    let old_next_element_sibling = node.next_element_sibling();
    let old_assigned_slot = node.assigned_slot();

    // 9. Run the live range pre-remove steps, given node.
    live_range_pre_remove_steps(tree, node);

    // 10. For each NodeIterator object iterator whose root’s node document is node’s node document: run the
    //     NodeIterator pre-remove steps given node and iterator.
    run_node_iterator_pre_remove_steps(tree, node);

    // 11. Let oldPreviousSibling be node’s previous sibling.
    let old_previous_sibling = node.previous_sibling();

    // 12. Let oldNextSibling be node’s next sibling.
    let old_next_sibling = node.next_sibling();

    // 13. Remove node from oldParent’s children.
    links::remove_child(tree, old_parent, node);

    // 14. If node is assigned, then run assign slottables for node’s assigned slot.
    // 15. If oldParent’s root is a shadow root, and oldParent is a slot whose assigned nodes is empty, then run signal
    //     a slot change for oldParent.
    // 16. If node has an inclusive descendant that is a slot:
    //     1. Run assign slottables for a tree with oldParent’s root.
    //     2. Run assign slottables for a tree with node.
    assign_slots_after_unlinking(tree, node, old_parent, old_parent_root);

    // 17. Add transient registered observers given node and oldParent.
    add_transient_registered_observers(tree, node, old_parent);

    // 18. If child is non-null:
    //     1. For each live range whose start node is newParent and start offset is greater than child’s index:
    //        increase its start offset by 1.
    //     2. For each live range whose end node is newParent and end offset is greater than child’s index: increase
    //        its end offset by 1.
    if let Some(child) = child {
        adjust_live_ranges_for_insertion(tree, new_parent, child, 1, &mut ReferenceChildIndex::default());
    }

    // 19. Let newPreviousSibling be child’s previous sibling if child is non-null, and newParent’s last child
    //     otherwise.
    let new_previous_sibling = match child {
        Some(child) => child.previous_sibling(),
        None => new_parent.last_child(),
    };

    // 20. If child is null, then append node to newParent’s children.
    // 21. Otherwise, insert node into newParent’s children before child’s index.
    links::insert_child(tree, new_parent, node, child);

    // NB: The elements with IDs of a subtree that moves within a connected document move between the maps of elements
    //     by ID of the trees it moves between, see id_map.rs.
    // NB: So do the potentially named elements of the document, see html/named_properties.rs.
    if node.is_connected() {
        let new_root = node.root();
        let mut moved_named_elements = named_properties::MovedElements::default();
        for inclusive_descendant in shadow_including_inclusive_descendants(node) {
            id_map::element_moved(tree, inclusive_descendant, old_parent_root, new_root);
            moved_named_elements.note(tree, inclusive_descendant);
        }
        moved_named_elements.finish(node.document());
    }

    crate::css::style::arrival_walk::record_node_moved(tree, node, old_parent, new_parent);
    if node.is_element() {
        record_element_moved(
            tree,
            node,
            old_parent,
            old_previous_element_sibling,
            old_next_element_sibling,
            old_assigned_slot,
        );
    }
    // NB: The dir=auto ancestors resolve their direction from the text under them, which a moved element can hold.
    if node.is_element() || is_text(node.read(tree)) {
        if old_parent.is_element() && old_parent.is_connected() {
            invalidate_style_after_text_change_under(tree, old_parent);
        }
        if new_parent.is_element() && new_parent != old_parent {
            invalidate_style_after_text_change_under(tree, new_parent);
        }
    }
    if node.is_connected() {
        set_needs_layout_tree_update(tree, node, LayoutTreeUpdateReason::NodeInsertBefore);
        set_needs_layout_tree_update(tree, new_parent, LayoutTreeUpdateReason::NodeInsertBefore);
    }
    // NB: Refresh lookup caches before moving steps can query the completed tree change.
    document::subtree_was_moved(tree, node.document(), node, old_parent_root);
    invalidate_shadow_host_focus_after_move(tree, node, old_parent_root);
    if holds_a_propagating_state_source {
        invalidate_after_subtree_holding_a_state_source_left(node, old_assigned_slot.unwrap_or(old_parent));
    }

    // 22. If newParent is a shadow host whose shadow root’s slot assignment is "named" and node is a slottable, then
    //     assign a slot for node.
    // 23. If newParent’s root is a shadow root, and newParent is a slot whose assigned nodes is empty, then run signal
    //     a slot change for newParent.
    // 24. Run assign slottables for a tree with node’s root.
    assign_slots_after_linking(tree, new_parent, node, links::SubtreeRoots::All);

    // 25. For each shadow-including inclusive descendant inclusiveDescendant of node, in shadow-including tree order:
    for_each_shadow_including_inclusive_descendant(node, &mut |inclusive_descendant| {
        // 1. Let isSubtreeRoot be true if inclusiveDescendant is node; otherwise false.
        let is_subtree_root = match inclusive_descendant == node {
            true => IsSubtreeRoot::Yes,
            false => IsSubtreeRoot::No,
        };

        // OPTIMIZATION: The cores tell which nodes the moving steps have nothing to do for, see steps.rs. Neither is
        //               such a node custom with a connected newParent.
        if moving_steps_do_nothing(inclusive_descendant, is_subtree_root) {
            return;
        }

        // 2. If inclusiveDescendant is custom and newParent is connected, then enqueue a custom element callback
        //    reaction with inclusiveDescendant, callback name "connectedMoveCallback", and « ».
        if is_custom(inclusive_descendant) && new_parent.is_connected() {
            enqueue_a_custom_element_callback_reaction(
                tree,
                inclusive_descendant,
                LifecycleCallback::ConnectedMoveCallback,
            );
        }

        // 3. Run the moving steps with inclusiveDescendant, isSubtreeRoot, and oldParent.
        //    NOTE: Because the move algorithm is a separate primitive from insert and remove, it does not invoke the
        //          insertion steps or removing steps for inclusiveDescendant.
        run_moving_steps(tree, inclusive_descendant, is_subtree_root, old_parent, node);
    });

    if !elements.is_empty() {
        for (&element, was_read_write) in elements.as_slice().iter().zip(previous_read_write_states) {
            invalidate_after_read_write_state_change(tree, element, was_read_write);
        }
        invalidate_after_focused_element_keyboard_input_change(tree, node.document());
    }

    bump_dom_tree_version(tree, old_parent);
    bump_dom_tree_version(tree, new_parent);

    // NB: A move runs no children changed steps, which is where a media element keeps its resource selection pointer in
    //     place and resumes a selection that waits for a new source.
    if old_parent.class_id().is_a(NodeClassId::HTMLMediaElement) {
        media::child_moved_out(tree, old_parent, node, old_previous_sibling);
    }
    if new_parent.class_id().is_a(NodeClassId::HTMLMediaElement) {
        media::child_moved_in(tree, new_parent);
    }

    Ok(Moved {
        old_parent,
        old_previous_sibling,
        old_next_sibling,
        new_previous_sibling,
    })
}

#[cfg(test)]
mod tests {
    use super::super::test_tree::append_child;
    use super::super::test_tree::node;
    use super::super::test_tree::shadow_root;
    use super::MoveValidity::*;
    use super::*;

    #[test]
    fn a_node_moves_only_within_its_shadow_including_root() {
        let main_thread = MainThread::for_test();
        let document = node(&main_thread, NodeType::DOCUMENT_NODE);
        let html = node(&main_thread, NodeType::ELEMENT_NODE);
        let host = node(&main_thread, NodeType::ELEMENT_NODE);
        let moved = node(&main_thread, NodeType::ELEMENT_NODE);
        append_child(document, html);
        append_child(html, host);
        append_child(html, moved);
        let shadow_root = shadow_root(&main_thread, host);
        let in_shadow_tree = node(&main_thread, NodeType::ELEMENT_NODE);
        append_child(shadow_root, in_shadow_tree);
        let elsewhere = node(&main_thread, NodeType::ELEMENT_NODE);

        assert_eq!(in_shadow_tree.shadow_including_root(), document);
        assert_eq!(ensure_move_validity(moved, in_shadow_tree, None), Valid);
        assert_eq!(
            ensure_move_validity(moved, host, Some(moved)),
            ChildIsNotAChildOfNewParent
        );
        assert_eq!(
            ensure_move_validity(moved, elsewhere, None),
            NotInTheSameShadowIncludingRoot
        );
        assert_eq!(
            ensure_move_validity(html, in_shadow_tree, None),
            NodeIsAnAncestorOfNewParent
        );
    }

    #[test]
    fn only_elements_and_character_data_move_and_a_document_keeps_one_element() {
        let main_thread = MainThread::for_test();
        let document = node(&main_thread, NodeType::DOCUMENT_NODE);
        let doctype = node(&main_thread, NodeType::DOCUMENT_TYPE_NODE);
        let html = node(&main_thread, NodeType::ELEMENT_NODE);
        append_child(document, doctype);
        append_child(document, html);
        let [element, text, comment, fragment] = [
            NodeType::ELEMENT_NODE,
            NodeType::TEXT_NODE,
            NodeType::COMMENT_NODE,
            NodeType::DOCUMENT_FRAGMENT_NODE,
        ]
        .map(|node_type| {
            let moved = node(&main_thread, node_type);
            append_child(html, moved);
            moved
        });

        assert_eq!(ensure_move_validity(comment, document, None), Valid);
        assert_eq!(ensure_move_validity(fragment, html, None), InvalidNodeType);
        assert_eq!(ensure_move_validity(doctype, html, None), InvalidNodeType);
        assert_eq!(ensure_move_validity(text, document, None), InvalidNodeType);
        assert_eq!(ensure_move_validity(element, document, None), InvalidNodeType);
        assert_eq!(ensure_move_validity(element, html, Some(text)), Valid);
    }
}
