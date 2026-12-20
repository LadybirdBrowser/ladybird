/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a slot's assigned nodes tell the style engine, and the `:focus-within` chains they move.

use super::engine_calls::EngineWrite;
use super::tree::StyleNodeID;
use crate::css::state_invalidation::republish_focus_within;
use crate::dom::node_ref::NodeRef;
use crate::dom::slots;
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
