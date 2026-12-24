/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether each node is inside a blocking wheel event handler: whether it, or a node its wheel events pass through on
//! the way to the root, has a wheel event listener that can cancel the scroll.

use super::cssom_view::document_element;
use super::entry_node::EntryNode;
use super::event_listeners::{EventListenerQuery, event_listener_list_has};
use super::layout_invalidation::{
    RepaintBackdrop, may_have_layout_box, publish_dom_paint_facts, set_needs_repaint_and_hit_test,
    set_subtree_needs_repaint,
};
use super::node_core::{CPP_NODE_INSIDE_BLOCKING_WHEEL_EVENT_HANDLER, NodeType};
use super::node_ref::NodeRef;
use super::slots::{assign_slottables_of_slot_if_needed, is_slot, slot_core};
use super::top_layer::rendered_in_top_layer;
use super::tree::for_each_shadow_including_inclusive_descendant;
use crate::html::body::{body_element, is_body_or_frameset};
use crate::stage::MainThread;

fn is_inside_blocking_wheel_event_handler(node: NodeRef) -> bool {
    node.cpp_flags().has(CPP_NODE_INSIDE_BLOCKING_WHEEL_EVENT_HANDLER)
}

/// Derives the state of `node` again after its place in the tree changed.
pub(crate) fn derive_state_after_tree_change(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // NB: The walks that bring nodes somewhere new visit them in shadow-including tree order, so the parent of the node
    //     has settled by now, and one step is enough.
    if !node.document_core().may_have_blocking_wheel_event_listener() {
        return;
    }
    if is_slot(node) {
        update_state_for_subtree(main_thread, node);
    } else {
        update_state(main_thread, node);
    }
}

fn is_root_wheel_event_target(node: NodeRef) -> bool {
    if node.node_type() == NodeType::DOCUMENT_NODE {
        return true;
    }
    if !node.is_element() {
        return false;
    }
    let document = node.document();
    document_element(document) == Some(node) || (is_body_or_frameset(node) && body_element(document) == Some(node))
}

/// Derives the state of `node` from that of its parent in the flat tree, and returns whether it changed.
fn update_state(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    let was_inside = is_inside_blocking_wheel_event_handler(node);
    node.cpp_flags()
        .set(CPP_NODE_INSIDE_BLOCKING_WHEEL_EVENT_HANDLER, false);
    let assigned_slot = node.assigned_slot();
    let mut is_inside = false;
    if let Some(parent) = assigned_slot.or_else(|| node.parent_or_shadow_host()) {
        // A shadow root or assigned slot may not have derived its inherited state yet.
        if assigned_slot.is_some() || parent.is_shadow_root() {
            update_state(main_thread, parent);
        }
        is_inside = is_inside_blocking_wheel_event_handler(parent);
    }

    if !is_inside && !is_root_wheel_event_target(node) {
        is_inside = event_listener_list_has(&node.into(), EventListenerQuery::BlockingWheel, 0);
    }
    node.cpp_flags()
        .set(CPP_NODE_INSIDE_BLOCKING_WHEEL_EVENT_HANDLER, is_inside);

    let flipped = was_inside != is_inside;
    if flipped {
        publish_dom_paint_facts(main_thread, node);
    }
    flipped
}

/// Derives the state of the shadow-including inclusive descendants of `root` and the nodes assigned to its slots.
pub(super) fn update_state_for_subtree(main_thread: &mut MainThread<'_>, root: NodeRef) {
    if is_root_wheel_event_target(root) {
        update_state(main_thread, root);
        return;
    }

    let marks_subtree = may_have_layout_box(root);
    let mut any_flipped = false;
    for_each_shadow_including_inclusive_descendant(root, &mut |node| {
        if !update_state(main_thread, node) {
            return;
        }
        any_flipped = true;
        // Assigned nodes are outside the slot's DOM subtree, but their wheel events pass through it.
        if is_slot(node) {
            assign_slottables_of_slot_if_needed(main_thread, node);
            for index in 0..slot_core(&node).assigned_nodes().len() {
                update_state_for_subtree(main_thread, slot_core(&node).assigned_nodes().get(index));
            }
        }
        // A top layer element's boxes are outside the subtree's box.
        if rendered_in_top_layer(node) {
            set_subtree_needs_repaint(main_thread, node, RepaintBackdrop::Yes);
        } else if !marks_subtree {
            set_needs_repaint_and_hit_test(main_thread, node);
        }
    });
    if any_flipped && marks_subtree {
        set_subtree_needs_repaint(main_thread, root, RepaintBackdrop::No);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_update_blocking_wheel_event_handler_state_for_subtree(root: EntryNode<'_>) {
    let (mut main_thread, root) = root.enter();
    update_state_for_subtree(&mut main_thread, root);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_derive_blocking_wheel_event_handler_state_after_tree_change(node: EntryNode<'_>) {
    let (mut main_thread, node) = node.enter();
    derive_state_after_tree_change(&mut main_thread, node);
}
