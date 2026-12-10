/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether a node is editable or an editing host, and the editing host of a node, as the flags C++ keeps on each node
//! for contenteditable and designMode answer it.

use super::node_class::NodeClassId;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::prefix::{CONTENT_EDITABLE_STATE_FALSE, CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY, CONTENT_EDITABLE_STATE_TRUE};
use crate::html::focus::is_inert;
use crate::stage::MainThread;

/// Whether `node` is in an editable subtree: it is editable or an editing host, or it is a document whose design mode
/// is enabled.
pub(crate) fn is_in_editable_subtree(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    node.read(main_thread).core().is_in_editable_subtree()
}

/// https://w3c.github.io/editing/docs/execCommand/#editable
pub(crate) fn is_editable(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    // OPTIMIZATION: Nothing below an unedited parent is editable, which answers for nearly every node without asking
    //               what kind of node it is.
    let Some(parent) = node.parent() else {
        return false;
    };
    if !is_in_editable_subtree(main_thread, parent) {
        return false;
    }

    // Something is editable if it is a node; it is not an editing host;
    if is_editing_host(main_thread, node) {
        return false;
    }

    // it does not have a contenteditable attribute set to the false state;
    let html_element = node.html_element_prefix();
    if html_element.is_some_and(|prefix| prefix.content_editable_state() == CONTENT_EDITABLE_STATE_FALSE) {
        return false;
    }

    // its parent is an editing host or editable;
    // NB: Checked first, above.

    // https://html.spec.whatwg.org/multipage/interaction.html#inert-subtrees
    // When a node is inert:
    // - If it is editable, the node behaves as if it were non-editable.
    if is_inert(node) {
        return false;
    }

    // and either it is an HTML element,
    if html_element.is_some() {
        return true;
    }

    // or it is an svg or math element,
    let class = node.class_id();
    if class.is_a(NodeClassId::SVGElement) || class.is_a(NodeClassId::MathMLElement) {
        return true;
    }

    // or it is not an Element and its parent is an HTML element.
    !node.is_element() && parent.class_id().is_a(NodeClassId::HTMLElement)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#editing-host
pub(crate) fn is_editing_host(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    // NOTE: Both conditions below require this to be an HTML element.
    let Some(prefix) = node.html_element_prefix() else {
        return false;
    };

    // An editing host is either an HTML element with its contenteditable attribute in the true state or
    // plaintext-only state,
    // AD-HOC: Only return true here if this node is not the child of another editable node or an editing host,
    //         effectively merging this potential editing host with its editing host ancestor. This causes a call to
    //         `editing_host()` to automatically traverse to the top-most editing host.
    let state = prefix.content_editable_state();
    let parent = node.parent();
    let hosts_by_attribute = (state == CONTENT_EDITABLE_STATE_TRUE || state == CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY)
        && parent.is_none_or(|parent| !is_in_editable_subtree(main_thread, parent));

    // or a child HTML element of a Document whose design mode enabled is true.
    // NB: A document is in an editable subtree exactly where its design mode is enabled.
    let is_child_of_design_mode_document = parent.is_some_and(|parent| {
        parent.node_type() == NodeType::DOCUMENT_NODE && is_in_editable_subtree(main_thread, parent)
    });
    if !hosts_by_attribute && !is_child_of_design_mode_document {
        return false;
    }

    // INTEROP: See DOM::Node::recompute_editable_subtree_flag(). Select, optgroup and option elements are not editing
    //          hosts either.
    let class = node.class_id();
    !class.is_a(NodeClassId::HTMLSelectElement)
        && !class.is_a(NodeClassId::HTMLOptGroupElement)
        && !class.is_a(NodeClassId::HTMLOptionElement)
}

/// Whether `node` is editable or an editing host.
pub(crate) fn is_editable_or_editing_host(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    is_editable(main_thread, node) || is_editing_host(main_thread, node)
}

/// https://w3c.github.io/editing/docs/execCommand/#editing-host-of
pub(crate) fn editing_host(main_thread: &MainThread<'_>, node: NodeRef) -> Option<NodeRef> {
    // node itself, if node is an editing host;
    if is_editing_host(main_thread, node) {
        return Some(node);
    }

    // or the nearest ancestor of node that is an editing host, if node is editable.
    if is_editable(main_thread, node) {
        let host = core::iter::successors(node.parent(), |ancestor| ancestor.parent())
            .find(|&ancestor| is_editing_host(main_thread, ancestor));
        return Some(host.expect("an editable node has an editing host"));
    }

    // The editing host of node is null if node is neither editable nor an editing host;
    None
}
