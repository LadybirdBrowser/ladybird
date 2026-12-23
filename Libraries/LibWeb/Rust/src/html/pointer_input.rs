/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of the input of pointing devices that need the tree, style and layout of a document, for
//! Bindings/Rust/src/ui_events and Page/EventHandler.cpp.

use core::ptr::NonNull;

use crate::css::style::arrival_walk::record_hover;
use crate::css::style::style_nodes::node_for_style_node;
use crate::css::style::tree::StyleNodeID;
use crate::dom::bindings::{OnMainThread, OnMainThreadByContract, main_thread_and_node};
use crate::dom::cssom_view::{document_and_host, forced_read};
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::html::offset_parent::flat_tree_parent_element;
use crate::layout::node_data::{
    GENERATED_FOR_AFTER, GENERATED_FOR_BACKDROP, GENERATED_FOR_BEFORE, NodeKind, NodeSlotId,
};
use crate::layout::row_reads::RowIdentities;
use crate::stage::MainThread;

unsafe extern "C" {
    /// Makes `node`, or none where it is null, the hovered node of the document.
    fn web_dom_document_set_hovered_node(document: &NodeCell, node: Option<&NodeCell>);
}

/// Notes that the boundary events of a pointer target a node of `document`, so that the removal of one moves the target.
pub fn note_pointer_boundary_target(cx: impl OnMainThread, document: &NodeCell) {
    let (main_thread, document) = main_thread_and_node(cx, document);
    document
        .read(&main_thread)
        .document_core()
        .note_pointer_boundary_target();
}

/// Moves the hover of `document` to `node`, which the boundary events of the mouse move to, or away from it.
pub fn set_hovered_node(cx: impl OnMainThread, document: &NodeCell, node: Option<&NodeCell>) {
    // The style's hover follows the node the events hover. A hover beside the host may have moved it already, while the
    // hovered node of the events stayed.
    let (main_thread, document_node) = main_thread_and_node(cx, document);
    if let Some(host) = document_and_host(&main_thread, document_node) {
        // A node that is no element hovers the element it is inside of.
        let element = node.and_then(|node| {
            let (_, node) = main_thread_and_node(cx, node);
            if node.is_element() {
                Some(node)
            } else {
                node.parent().filter(|parent| parent.is_element())
            }
        });
        let target = element.and_then(|element| element.read(&main_thread).core().style_node_id());
        record_hover(host, document_node, target);
    }
    // SAFETY: The nodes are live.
    unsafe { web_dom_document_set_hovered_node(document, node) };
    if node.is_some() {
        note_pointer_boundary_target(cx, document);
    }
}

/// The node that a row of the layout is of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NodeOfRow {
    Document,
    /// An element or a text node.
    StyleNode(StyleNodeID),
}

impl NodeOfRow {
    fn of_node(main_thread: &MainThread<'_>, node: NodeRef) -> Option<Self> {
        if node.is_document() {
            return Some(Self::Document);
        }
        node.read(main_thread).core().style_node_id().map(Self::StyleNode)
    }

    fn of_row(rows: &RowIdentities, slot: NodeSlotId) -> Option<Self> {
        if rows.is_anonymous(slot) {
            return None;
        }
        // The document has no StyleNodeID; its row is the viewport.
        if rows.shell_facts(slot)?.kind == NodeKind::Viewport {
            return Some(Self::Document);
        }
        rows.style_node(slot).map(Self::StyleNode)
    }

    fn is_element(self) -> bool {
        matches!(self, Self::StyleNode(style_node) if style_node.element_index().is_some())
    }

    fn is_text(self) -> bool {
        self != Self::Document && !self.is_element()
    }

    fn resolve(self, document: NodeRef) -> Option<NodeRef> {
        match self {
            Self::Document => Some(document),
            Self::StyleNode(style_node) => node_for_style_node(document, style_node.raw()),
        }
    }
}

/// The node that the events of a pointer over `node`, in the box in `slot`, are dispatched to, which is an element unless
/// the pointer is over nothing but the viewport, and the box that their coordinates are relative to.
fn event_dispatch_target(
    main_thread: &MainThread<'_>,
    node: NodeRef,
    mut slot: NodeSlotId,
) -> Option<(NodeRef, NodeSlotId)> {
    let document = node.document();
    let host = document_and_host(main_thread, document)?;
    let rows = host.row_identities(forced_read());
    let mut node_of_row = NodeOfRow::of_node(main_thread, node)?;
    if matches!(
        rows.generated_for(slot),
        GENERATED_FOR_BACKDROP | GENERATED_FOR_AFTER | GENERATED_FOR_BEFORE
    ) {
        let generator = rows.style_node(slot)?;
        node_of_row = NodeOfRow::StyleNode(generator);
        if let Some(generator_row) = rows.bound_row(generator).filter(|&row| rows.shell_facts(row).is_some()) {
            slot = generator_row;
        }
    }

    // NB: Text dispatches to its parent element in the flat tree, which has no box of its own when it is
    //     `display: contents`. The walk below still finds the box the event coordinates are relative to.
    let text_parent = node_of_row
        .is_text()
        .then(|| node_of_row.resolve(document))
        .flatten()
        .and_then(flat_tree_parent_element);

    while !node_of_row.is_element() {
        if let Some(node_of_this_row) = NodeOfRow::of_row(&rows, slot)
            && node_of_this_row != node_of_row
        {
            node_of_row = node_of_this_row;
            continue;
        }
        let Some(parent) = rows.parent(slot) else {
            break;
        };
        slot = parent;
    }
    Some((text_parent.or_else(|| node_of_row.resolve(document))?, slot))
}

/// See [`event_dispatch_target`], for C++, which has `slot` replaced with the box the coordinates are relative to.
///
/// # Safety
///
/// The node must be live, the slot must hold a box of the layout of its document, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_event_dispatch_target(
    node: &NodeCell,
    slot: &mut NodeSlotId,
) -> Option<NonNull<NodeCell>> {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, node) = main_thread_and_node(unsafe { OnMainThreadByContract::new() }, node);
    let (target, box_of_coordinates) = event_dispatch_target(&main_thread, node, *slot)?;
    *slot = box_of_coordinates;
    Some(NonNull::from(target.cell()))
}
