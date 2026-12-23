/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of the input of pointing devices that need the tree, style and layout of a document, for
//! Bindings/Rust/src/ui_events and Page/EventHandler.cpp.

use crate::css::style::arrival_walk::record_hover;
use crate::dom::bindings::{OnMainThread, main_thread_and_node};
use crate::dom::cssom_view::document_and_host;
use crate::dom::node::NodeCell;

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
