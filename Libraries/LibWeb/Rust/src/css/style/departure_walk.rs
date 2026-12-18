/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The departure of subtrees leaving the tree, where every node in them gives up its style node identity and every
//! element records its departure while the relations it leaves are still readable, and the move of an element that
//! stays in the tree.

use super::arrival_walk::{self, assigned_slot_identity_of, identify_style_tree_parent_of};
use super::arrivals;
use super::boundary::StyleChange;
use super::bridge::{FfiFeatureKind, FfiFeatureValueKind, FfiLocalFeatureDelta};
use super::dom_inputs::{self, OldPlace};
use super::dom_tree_relations::PreviousSiblings;
use super::element_parts;
use super::engine_calls::EngineWrite;
use super::tree::StyleNodeID;
use crate::dom::element_core::ELEMENT_INITIAL_STYLE_FEATURES_PENDING;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT, NodeType};
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::slots;
use crate::html::html_element;
use crate::render_state::{ArenaChange, DocumentHost};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// Answers the element the hover of `document` is on or inside of, or null.
    fn web_css_hovered_element(document: &NodeCell) -> *const NodeCell;
    /// Republishes what the ancestors of `element`, which moved to another parent, decide for it and the shadow-including
    /// descendants: the adjustment facts and box kinds of SVG elements, the hints of table cells, and its inherited
    /// input.
    fn web_css_republish_context_of_moved_subtree(element: &NodeCell);
}

fn is_text(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::Text)
}

/// The host to record the departure of `node` into, which every node of the subtree it departs with answers alike, as
/// they are all connected or all not.
fn departure_host(node: &NodeRef) -> Option<&DocumentHost> {
    if !node.is_connected() {
        return None;
    }
    node.document_core().style_engine_host()
}

fn record_element_relinked(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    element: NodeRef,
    assigned_slot: u32,
    old_assigned_slot: u32,
) {
    host.engine_memo()
        .arrivals
        .request_frame_for_first_recorded_input(host, element.document(), true);
    let element = element.read(main_thread).as_element().expect("the node is an element");
    dom_inputs::stage_element_relinked(host, element, assigned_slot, old_assigned_slot, None);
}

fn record_element_disconnecting(
    main_thread: &mut MainThread<'_>,
    host: Option<&DocumentHost>,
    element: NodeRef,
    previous_siblings: PreviousSiblings,
) {
    let (Some(host), Some(style_node)) = (host, element.style_node_id()) else {
        return;
    };

    // Removing a slot can leave its slottables with no replacement. Their departure is published while the slot still
    // has an identity: assignment runs after the disconnect walk and cannot name the old slot by then.
    if element.class_id().is_a(NodeClassId::HTMLSlotElement) {
        arrival_walk::assign_slottables_if_needed(main_thread, element);
        for index in 0..slots::assigned_node_count(element) {
            let assigned = slots::assigned_node(element, index);
            if !assigned.is_element() || assigned.style_node_id().is_none() {
                continue;
            }
            identify_style_tree_parent_of(host, assigned);
            let old_assigned_slot = assigned_slot_identity_of(assigned);
            record_element_relinked(main_thread, host, assigned, 0, old_assigned_slot);
        }
    }

    arrival_walk::cancel_deferred_element_initial_features(host, element);

    identify_style_tree_parent_of(host, element);
    let assigned_slot = assigned_slot_identity_of(element);
    host.engine_memo()
        .arrivals
        .request_frame_for_first_recorded_input(host, element.document(), true);
    let read = element.read(main_thread).as_element().expect("the node is an element");
    dom_inputs::stage_element_departure(host, read, previous_siblings, assigned_slot);

    // Dropping the identity is what makes a second removal a no-op rather than a double retirement.
    host.engine_memo().style_nodes.unregister(host, style_node);
    arrival_walk::clear_style_node_id(element);
}

/// Gives up the identity of `shadow_root` once every element of its tree recorded its own removal, so nothing still
/// names the root as a parent.
fn record_shadow_root_disconnecting(main_thread: &MainThread<'_>, shadow_root: NodeRef) {
    let Some(style_node) = shadow_root.style_node_id() else {
        return;
    };
    if let Some(host) = shadow_root.document_core().style_engine_host() {
        if shadow_root.is_connected() {
            host.engine_memo()
                .arrivals
                .request_frame_for_first_recorded_input(host, shadow_root.document(), true);
            dom_inputs::stage_shadow_root_departure(host, shadow_root.read(main_thread));
        }
        host.engine_memo().style_nodes.unregister(host, style_node);
    }
    shadow_root.set_style_node_id(None);
}

/// The nodes to report in a departing subtree, in shadow-including tree order. The list always includes the root,
/// nodes with a style identity, elements whose children wait to arrive and shadow roots. See
/// descendant_needs_removal_report() in Node.cpp.
enum Departing<'n> {
    Listed(&'n [NodeRef]),
    Walked,
}

/// The node after `node` in shadow-including tree order among the shadow-including inclusive descendants of `root`.
pub(super) fn next_shadow_including(node: NodeRef, root: NodeRef) -> Option<NodeRef> {
    if node.is_element()
        && let Some(shadow_root) = node.shadow_root()
    {
        return Some(shadow_root);
    }
    if let Some(child) = node.first_child() {
        return Some(child);
    }
    let mut node = node;
    loop {
        if node == root {
            return None;
        }
        if let Some(sibling) = node.next_sibling() {
            return Some(sibling);
        }
        match node.parent() {
            Some(parent) => node = parent,
            None => {
                let shadow_host = node
                    .host()
                    .expect("a node without a parent below the root is a shadow root");
                if let Some(child) = shadow_host.first_child() {
                    return Some(child);
                }
                node = shadow_host;
            }
        }
    }
}

/// Records the departure of `root` and its shadow-including descendants. `root_previous_siblings` tells whether the
/// previous siblings of `root` still stand in the engine's tree.
fn record_subtree_disconnecting(
    main_thread: &mut MainThread<'_>,
    root: NodeRef,
    root_previous_siblings: PreviousSiblings,
    departing: Departing<'_>,
) {
    let host = departure_host(&root);
    let document = root.document();
    // A hovered element that leaves the document takes the engine's hover off it, until it arrives again.
    if let Some(host) = host {
        // SAFETY: The document is live, and the hovered element is live while nothing runs.
        let hovered = unsafe { web_css_hovered_element(document.cell()).as_ref() }
            .map(|hovered| unsafe { NodeRef::from_cell(hovered, main_thread) });
        if let Some(hovered) = hovered
            && is_shadow_including_inclusive_descendant_of(hovered, root)
        {
            arrival_walk::record_hover(host, document, None);
        }
    }
    // Only the root leaves a child sequence that stays in the tree. Every node below it leaves with the sequence it
    // belongs to. A shadow root holds no place in a child sequence.
    if let Some(host) = host
        && let Some(style_node) = root.style_node_id()
        && !root.is_shadow_root()
    {
        host.queue_change(ArenaChange::Style(StyleChange::UnlinkStyleNodeFromDomOrder {
            node: style_node,
            parent: root.parent().and_then(NodeRef::style_node_id),
        }));
    }
    // NB: The scope of each shadow tree is numbered as the walk enters it, which the engine reads from the shadow root
    //     as an element in that tree departs.
    let scopes = document.document_core().style_engine_host();
    let mut departing_texts = Vec::new();
    with_rooted_nodes(main_thread, |main_thread, shadow_roots: &mut RootedNodes<'_>| {
        let mut disconnect = |main_thread: &mut MainThread<'_>, node: NodeRef| {
            if node.is_element() {
                // Children that waited leave with the element, which takes them in again as a whole wherever it
                // arrives.
                arrivals::set(node, CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT, false);
                let previous_siblings = if node == root {
                    root_previous_siblings
                } else {
                    PreviousSiblings::Departed
                };
                record_element_disconnecting(main_thread, host, node, previous_siblings);
            } else if is_text(node) {
                if let Some(host) = host
                    && let Some(style_node) = node.style_node_id()
                {
                    departing_texts.push(style_node);
                    host.engine_memo().style_nodes.unregister(host, style_node);
                    arrival_walk::clear_style_node_id(node);
                }
            } else if node.is_shadow_root() {
                shadow_roots.push(node);
            }
        };
        let number_scope = |node: NodeRef| {
            if node.is_shadow_root()
                && let Some(scopes) = scopes
            {
                scopes.engine_memo().style_nodes.tree_scope_of(node);
            }
        };
        match departing {
            Departing::Listed(nodes) => {
                for &node in nodes {
                    number_scope(node);
                    disconnect(main_thread, node);
                }
            }
            Departing::Walked => {
                let mut next = Some(root);
                while let Some(node) = next {
                    number_scope(node);
                    disconnect(main_thread, node);
                    next = next_shadow_including(node, root);
                }
            }
        }
        if let Some(host) = host
            && !departing_texts.is_empty()
        {
            let nodes: Box<[StyleNodeID]> = core::mem::take(&mut departing_texts).into();
            host.engine_memo()
                .projection
                .borrow_mut()
                .retire_texts(nodes.iter().copied());
            host.queue_change(ArenaChange::Engine(EngineWrite::RetireTexts(nodes)));
        }
        // Only once no element still names a shadow root as its parent can the root give up its own identity.
        for index in 0..shadow_roots.len() {
            record_shadow_root_disconnecting(main_thread, shadow_roots.get(index));
        }
    });
}

/// Records the departure of `root`, the root of the view transition tree of a document element, which has no children
/// left, before it is unlinked from the document element.
pub(crate) fn record_view_transition_tree_disconnecting(main_thread: &mut MainThread<'_>, root: NodeRef) {
    record_subtree_disconnecting(main_thread, root, PreviousSiblings::Arrived, Departing::Walked);
}

/// Records the departure of `root` and its shadow-including descendants. The `count` nodes at `nodes` are the list
/// described by `Departing`. Where `count` is zero, walk the live tree from `root` instead.
///
/// # Safety
///
/// `root` must be a live node, and `nodes` the start of `count` live nodes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_subtree_disconnecting(
    root: &NodeCell,
    nodes: *const NodeRef,
    count: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, root) = unsafe { main_thread_and_node(root) };
    // A text or comment node leaving connects no element to record a delta from, but it can leave its parent empty,
    // and `:empty` is about the parent.
    if !root.is_element()
        && let Some(parent) = root.parent().filter(|parent| parent.is_element())
    {
        let counted_before = matches!(root.node_type(), NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE)
            && !root.read(&main_thread).data().is_empty();
        dom_inputs::record_element_emptiness_changed(&main_thread, parent, root, counted_before, false);
    }
    let departing = match count {
        0 => Departing::Walked,
        // SAFETY: Guaranteed by the caller.
        _ => Departing::Listed(unsafe { ak::slice_from_raw_parts(nodes, count) }),
    };
    record_subtree_disconnecting(&mut main_thread, root, PreviousSiblings::Arrived, departing);
}

/// Records the departure of the first children of `parent` that leave it, with their shadow-including descendants.
/// The `count` nodes at `nodes` hold a list as described by `Departing` for each child, in order.
///
/// # Safety
///
/// `parent` must be a live node, and `nodes` the start of `count` live nodes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_first_children_disconnecting(
    parent: &NodeCell,
    nodes: *const NodeRef,
    count: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, parent) = unsafe { main_thread_and_node(parent) };
    // SAFETY: Guaranteed by the caller.
    let nodes = unsafe { ak::slice_from_raw_parts(nodes, count) };

    // A text child leaving can leave its parent empty, and `:empty` is about the parent. Every text child with text
    // that leaves before the last one leaves that one behind, so only the departure of the last one of these children
    // empties the parent, and only where no child after them has text.
    // NB: The children after them are only looked at up to the first with text, so that removing many children in
    //     several runs does not look at the same children again for every run.
    let has_text = |node: NodeRef| is_text(node) && !node.read(&main_thread).data().is_empty();
    let mut last_child_with_text = None;
    if parent.is_element() {
        let mut last_child = None;
        for &node in nodes {
            if node.parent() != Some(parent) {
                continue;
            }
            last_child = Some(node);
            if has_text(node) {
                last_child_with_text = Some(node);
            }
        }
        if last_child_with_text.is_some() {
            let mut child = last_child.and_then(NodeRef::next_sibling);
            while let Some(current) = child {
                if has_text(current) {
                    last_child_with_text = None;
                    break;
                }
                child = current.next_sibling();
            }
        }
    }

    // NB: Each child leaves as a subtree of its own, in tree order, as it does when the children are removed one at a
    //     time. The nodes of a child's subtree are the run from the child up to the next child.
    let mut start = 0;
    while start < nodes.len() {
        let child = nodes[start];
        assert!(child.parent() == Some(parent));
        let mut end = start + 1;
        while end < nodes.len() && nodes[end].parent() != Some(parent) {
            end += 1;
        }

        if Some(child) == last_child_with_text {
            record_emptiness(parent);
        }

        // NB: Every previous sibling of the child has departed before it, so none is left to name, and scanning past
        //     them would make removing many children quadratic.
        record_subtree_disconnecting(
            &mut main_thread,
            child,
            PreviousSiblings::Departed,
            Departing::Listed(&nodes[start..end]),
        );
        start = end;
    }
}

/// Records that `element`, whose last child with text leaves, is empty, once its initial features are published.
fn record_emptiness(element: NodeRef) {
    let (Some(host), Some(style_node)) = (departure_host(&element), element.style_node_id()) else {
        return;
    };
    if element
        .element_core()
        .is_some_and(|core| core.flags() & ELEMENT_INITIAL_STYLE_FEATURES_PENDING != 0)
    {
        return;
    }
    host.engine_memo()
        .arrivals
        .request_frame_for_first_recorded_input(host, element.document(), false);
    host.engine_memo()
        .projection
        .borrow_mut()
        .writes()
        .record_ffi_local_feature(&FfiLocalFeatureDelta {
            node: style_node.raw(),
            feature_kind: FfiFeatureKind::Emptiness,
            name_atom: 0,
            new_kind: FfiFeatureValueKind::Present,
            new_atom: 0,
        });
}

/// Republishes the heading level of `element`, whose heading offset moved, and of its shadow-including descendants,
/// once it has taken its identity.
///
/// # Safety
///
/// `element` must be a live element, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_heading_levels_in_subtree(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, element) = unsafe { main_thread_and_node(element) };
    if let Some(host) = arrival_walk::identified_host(&element) {
        record_heading_levels_in_subtree(&main_thread, host, element);
    }
}

/// Republishes the heading level of `root`, whose ancestors' heading offsets changed, and of its shadow-including
/// descendants.
fn record_heading_levels_in_subtree(main_thread: &MainThread<'_>, host: &DocumentHost, root: NodeRef) {
    let mut next = Some(root);
    while let Some(node) = next {
        next = next_shadow_including(node, root);
        let Some(style_node) = node.style_node_id() else {
            continue;
        };
        let Some(core) = node.element_core() else {
            continue;
        };
        if core.flags() & ELEMENT_INITIAL_STYLE_FEATURES_PENDING != 0 {
            continue;
        }
        let level = match node.class_id().is_a(NodeClassId::HTMLHeadingElement) {
            true => html_element::computed_heading_level(main_thread, node).min(255) as u8,
            false => 0,
        };
        host.engine_memo()
            .projection
            .borrow_mut()
            .writes()
            .set_element_heading_level(style_node, level);
    }
}

/// Records that `element` moved without leaving the tree, from `old_parent` between `old_previous_sibling` and
/// `old_next_sibling`, assigned to `old_assigned_slot`. A move keeps the element's state and its identity, so nothing
/// disconnects and nothing connects, and only its relations move.
///
/// # Safety
///
/// `element` must be a live element, and each other node live or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_element_moved(
    element: &NodeCell,
    old_parent: Option<&NodeCell>,
    old_previous_sibling: Option<&NodeCell>,
    old_next_sibling: Option<&NodeCell>,
    old_assigned_slot: Option<&NodeCell>,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    let Some(host) = arrival_walk::identified_host(&element) else {
        return;
    };
    identify_style_tree_parent_of(host, element);
    // SAFETY: Guaranteed by the caller.
    let node = |cell: Option<&NodeCell>| cell.map(|cell| unsafe { NodeRef::from_cell(cell, &main_thread) });
    let old_place = OldPlace {
        parent: node(old_parent).map(|node| node.read(&main_thread)),
        previous_sibling: node(old_previous_sibling).map(|node| node.read(&main_thread)),
        next_sibling: node(old_next_sibling).map(|node| node.read(&main_thread)),
        assigned_slot: arrival_walk::style_node_of(node(old_assigned_slot)),
    };
    let read = element.read(&main_thread).as_element().expect("the node is an element");
    let delta = dom_inputs::element_move(read, assigned_slot_identity_of(element), &old_place);
    let (previous, relations) = (&delta.old_relations, &delta.new_relations);
    if previous.parent == relations.parent
        && previous.previous_element_sibling == relations.previous_element_sibling
        && previous.next_element_sibling == relations.next_element_sibling
        && previous.assigned_slot == relations.assigned_slot
    {
        return;
    }

    // A heading's level counts the heading offset its ancestors declare, so moving under a different ancestor can
    // change it without the element itself changing at all.
    record_heading_levels_in_subtree(&main_thread, host, element);

    if previous.parent != relations.parent {
        // Language and directionality resolve through the parent chain, but are published facts rather than computed
        // values. Republish them for the moved subtree from its new place.
        super::language_inputs::invalidate_style_after_parent_change(&mut main_thread, element);
        // SAFETY: The element is live.
        unsafe { web_css_republish_context_of_moved_subtree(element.cell()) };

        // The tree the element's light descendants stand in moved with it, which they answer for themselves. Their own
        // shadow trees are scopes of their own.
        if previous.tree_scope != relations.tree_scope {
            let mut next = element.next_in_subtree(element);
            while let Some(descendant) = next {
                next = descendant.next_in_subtree(element);
                if !descendant.is_element() || descendant.style_node_id().is_none() {
                    continue;
                }
                let assigned_slot = assigned_slot_identity_of(descendant);
                host.engine_memo()
                    .arrivals
                    .request_frame_for_first_recorded_input(host, descendant.document(), true);
                let read = descendant
                    .read(&main_thread)
                    .as_element()
                    .expect("the node is an element");
                dom_inputs::stage_element_relinked(host, read, assigned_slot, assigned_slot, Some(previous.tree_scope));
            }
            // The hosts an element and those below it are exposed to as parts are those of the tree it stands in.
            element_parts::record_parts_of_subtree_changed(&mut main_thread, element);
        }
    }

    // The relinking path rather than the neighbour one: a move rewrites the DOM's own links without going through
    // insertion or removal, and only a delta splices the engine's relation columns.
    host.engine_memo()
        .arrivals
        .request_frame_for_first_recorded_input(host, element.document(), true);
    host.engine_memo()
        .projection
        .borrow_mut()
        .writes()
        .record_ffi_tree_delta(&delta);
}
