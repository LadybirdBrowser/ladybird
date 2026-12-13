/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a slot's assigned nodes tell the style engine, and the `:focus-within` chains they move.

use super::bridge::FfiStateFact;
use super::dom_inputs;
use super::engine_calls::EngineWrite;
use super::tree::StyleNodeID;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;
use crate::dom::{slots, top_layer};
use crate::html::focus;
use crate::render_state::ArenaChange;
use crate::stage::MainThread;

/// Publishes the whole ordered list of the assigned nodes of `slot`, and the `:focus-within` chains it moves.
pub(crate) fn record_slot_assignment_changed(main_thread: &MainThread<'_>, slot: NodeRef) {
    // A slot is named for as long as it is in the engine's tree, and assignment runs inside the insertion that connects
    // it, before the connected flag is set. The identity is therefore the membership test here.
    let Some(slot_node) = slot.read(main_thread).core().style_node_id() else {
        return;
    };
    let Some(host) = slot.document_core().style_engine_host() else {
        return;
    };
    let assigned: Box<[StyleNodeID]> = (0..slots::assigned_node_count(slot))
        .filter_map(|index| slots::assigned_node(slot, index).style_node_id())
        .collect();
    host.engine_memo()
        .projection
        .borrow_mut()
        .writes()
        .set_slot_assigned_nodes(slot_node, &assigned);
    // NB: The hover's chain reads the slot's assigned nodes as the host wrote them.
    host.publish_element_writes();
    host.queue_change(ArenaChange::Engine(EngineWrite::SlotAssignedNodes));
    invalidate_style_after_slot_assignment_changed(slot);
}

/// A slot's assigned nodes and its fallback content stand in the flat tree below it by turns, so what it is assigned
/// moves the chain of a source among either of them.
fn invalidate_style_after_slot_assignment_changed(slot: NodeRef) {
    let Some(source) = focus::focused_area(slot.document()) else {
        return;
    };
    republish_focus_within(source);
    republish_focus_within(slot);
}

/// The nearest ancestor of `node` in the flat tree that is an element.
fn flat_tree_parent_element(node: NodeRef) -> Option<NodeRef> {
    std::iter::successors(flat_tree_parent(node), |&parent| flat_tree_parent(parent)).find(|parent| parent.is_element())
}

/// Each element `:focus-within` holds on in its document is asked its own answer, from `from` up the flat tree.
fn republish_focus_within(from: NodeRef) {
    let mut element = match from.is_element() {
        true => Some(from),
        false => flat_tree_parent_element(from),
    };
    while let Some(current) = element {
        dom_inputs::record_element_state_changed(current, FfiStateFact::FocusWithin, matches_focus_within(current));
        if top_layer::rendered_in_top_layer(current) {
            return;
        }
        element = flat_tree_parent_element(current);
    }
}

/// https://drafts.csswg.org/selectors-4/#useraction-pseudos
/// Specifically, if these match on a given element, they also match on the element's flat tree ancestors, up to and
/// including the first top layer element or the root element, whichever is encountered first.
fn matches_focus_within(element: NodeRef) -> bool {
    let mut node = focus::focused_area(element.document());
    while let Some(current) = node {
        if current == element {
            return true;
        }
        if current.is_element() && top_layer::rendered_in_top_layer(current) {
            return false;
        }
        node = flat_tree_parent(current);
    }
    false
}
