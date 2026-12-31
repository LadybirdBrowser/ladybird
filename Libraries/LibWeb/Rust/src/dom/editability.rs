/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether a node is editable or an editing host, the editing host of a node, and the flag kept on each node for
//! contenteditable and designMode that answers them.

use ak::Utf16View;

use super::cssom_view::document_element;
use super::document::{UpdateLayoutReason, update_layout};
use super::entry_node::EntryNode;
use super::hooks;
use super::layout_invalidation::{
    LayoutTreeUpdateReason, mark_box_editing_facts, publish_dom_paint_facts, set_needs_layout_tree_update,
    set_needs_repaint_and_hit_test,
};
use super::node_class::NodeClassId;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::pre_insert::is_text;
use super::prefix::{CONTENT_EDITABLE_STATE_FALSE, CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY, CONTENT_EDITABLE_STATE_TRUE};
use super::rooted_nodes::with_rooted_nodes;
use super::strings::units_are_ascii_whitespace;
use crate::css::element_states::element_matches_state;
use crate::css::state_invalidation::{
    invalidate_after_focused_element_keyboard_input_change, invalidate_after_read_write_state_change,
};
use crate::css::style::element_facts::{ELEMENT_FACTS_CONSTRUCTION, record_element_facts};
use crate::css::style::input_types::StateFact;
use crate::html::document_accessibility;
use crate::html::focus::{is_inert, run_focusing_steps_for};
use crate::html::text_control::is_text_control;
use crate::selection::core::get_selection;
use crate::stage::MainThread;

/// Whether `node` is in an editable subtree: it is editable or an editing host, or it is a document whose design mode
/// is enabled.
pub(crate) fn is_in_editable_subtree(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    node.read(main_thread).core().is_in_editable_subtree()
}

/// Whether `node` may be editable or an editing host. A false answer settles that it is neither without asking its kind.
pub(crate) fn may_be_editable_or_editing_host(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    is_in_editable_subtree(main_thread, node)
        || node.parent().is_some_and(|parent| {
            is_in_editable_subtree(main_thread, parent) || parent.node_type() == NodeType::DOCUMENT_NODE
        })
}

/// https://w3c.github.io/editing/docs/execCommand/#editable
pub(crate) fn is_editable(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    // https://html.spec.whatwg.org/multipage/interaction.html#inert-subtrees
    // When a node is inert:
    // - If it is editable, the node behaves as if it were non-editable.
    is_editable_even_if_inert(main_thread, node) && !is_inert(node)
}

/// https://w3c.github.io/editing/docs/execCommand/#editable
fn is_editable_even_if_inert(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    // OPTIMIZATION: Nothing below an unedited parent is editable, which answers for nearly every node without asking
    //               what kind of node it is.
    let Some(parent) = node.parent() else {
        return false;
    };
    if !is_in_editable_subtree(main_thread, parent) {
        return false;
    }
    // NB: A document is neither an editing host nor editable, even where its design mode is enabled.
    if parent.node_type() == NodeType::DOCUMENT_NODE {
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

    // INTEROP: See recompute_editable_subtree_flag(). A contenteditable attribute does not make select, optgroup and
    //          option elements editing hosts either.
    is_child_of_design_mode_document || (hosts_by_attribute && !is_select_optgroup_or_option(node))
}

fn is_select_optgroup_or_option(node: NodeRef) -> bool {
    let class = node.class_id();
    class.is_a(NodeClassId::HTMLSelectElement)
        || class.is_a(NodeClassId::HTMLOptGroupElement)
        || class.is_a(NodeClassId::HTMLOptionElement)
}

/// Whether `node` is editable or an editing host.
pub(crate) fn is_editable_or_editing_host(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    is_editable(main_thread, node) || is_editing_host(main_thread, node)
}

/// Whether `node` is editable or an editing host, where an inert node can be editable. Inertness keeps the user from
/// editing the node, but what a page can ask about it stays the same.
pub(crate) fn is_editable_or_editing_host_even_if_inert(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    is_editable_even_if_inert(main_thread, node) || is_editing_host(main_thread, node)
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

/// Has `node` keep whether it is in an editable subtree, and returns whether that changed.
pub(super) fn recompute_editable_subtree_flag(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    // NB: The flag of a document is whether its design mode is enabled, which set_design_mode_enabled() sets.
    if node.node_type() == NodeType::DOCUMENT_NODE {
        return false;
    }
    let state = node.html_element_prefix().map(|prefix| prefix.content_editable_state());
    let is_in_editable_subtree = match state {
        Some(CONTENT_EDITABLE_STATE_TRUE | CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY) => true,
        Some(CONTENT_EDITABLE_STATE_FALSE) => false,
        // NB: Design mode makes only an HTML element an editing host. Below any other root, nothing is editable.
        _ => node.parent().is_some_and(|parent| {
            self::is_in_editable_subtree(main_thread, parent)
                && (state.is_some() || parent.node_type() != NodeType::DOCUMENT_NODE)
        }),
    };

    // INTEROP: Browsers do not let editing modify the content of select, optgroup and option elements, even if
    //          they are in an editing host or have a contenteditable attribute. Their descendants are not editable.
    let is_in_editable_subtree = is_in_editable_subtree && !is_select_optgroup_or_option(node);

    let core = node.read(main_thread).core();
    let changed = is_in_editable_subtree != core.is_in_editable_subtree();
    core.set_in_editable_subtree(is_in_editable_subtree);
    changed
}

/// Whether the box of `node`, a Text node, produces a zero-width fragment even where the text is empty.
fn produces_line_box_fragment_when_empty(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    if !is_text(node.read(main_thread)) {
        return false;
    }
    let root = node.root();
    if root.is_shadow_root() && root.host().is_some_and(|host| is_text_control(&host)) {
        return true;
    }
    node.parent().is_some_and(|parent| is_editing_host(main_thread, parent))
}

fn recompute_editable_subtree_flags_and_repaint(main_thread: &mut MainThread<'_>, root: NodeRef) {
    for node in root.inclusive_descendants() {
        // NB: Editability determines each node's empty-editable caret target in the hit-test display list.
        if recompute_editable_subtree_flag(main_thread, node) {
            set_needs_repaint_and_hit_test(main_thread, node);
        }
        // NB: Whether an element is an editing host is one of the facts a layout row is built with.
        if node.is_element() {
            record_element_facts(main_thread, node, ELEMENT_FACTS_CONSTRUCTION);
        }
        publish_dom_paint_facts(main_thread, node);
        // NB: These can change where the node's own flag does not.
        let is_editing_host = is_editing_host(main_thread, node);
        let produces_line_box_fragment_when_empty = produces_line_box_fragment_when_empty(main_thread, node);
        mark_box_editing_facts(
            main_thread,
            node,
            is_editing_host,
            produces_line_box_fragment_when_empty,
        );
        // White space that renders nothing has no box, except where the caret anchors in it: an editing host's text.
        if is_text(node.read(main_thread))
            && node.is_connected()
            && units_are_ascii_whitespace(node.read(main_thread).data().units())
            && produces_line_box_fragment_when_empty != node.read(main_thread).core().has_layout_box()
        {
            if produces_line_box_fragment_when_empty {
                set_needs_layout_tree_update(main_thread, node, LayoutTreeUpdateReason::WhitespaceTextBoxChange);
            }
            if let Some(parent) = node.parent() {
                set_needs_layout_tree_update(main_thread, parent, LayoutTreeUpdateReason::WhitespaceTextBoxChange);
            }
        }
    }
    let document = root.document();
    hooks::keyboard_scroll_editability_changed(main_thread, document);
    invalidate_after_focused_element_keyboard_input_change(main_thread, document);
}

/// Runs `change`, and brings what follows from the editability of the nodes from `root` down up to date.
pub(crate) fn change_editability(
    main_thread: &mut MainThread<'_>,
    root: NodeRef,
    change: impl FnOnce(&mut MainThread<'_>),
) {
    with_rooted_nodes(main_thread, |main_thread, elements| {
        let mut previous_read_write_states = Vec::new();
        for node in root.inclusive_descendants().filter(|node| node.is_element()) {
            elements.push(node);
            previous_read_write_states.push(element_matches_state(main_thread, node, StateFact::ReadWrite));
        }

        change(main_thread);
        recompute_editable_subtree_flags_and_repaint(main_thread, root);

        for (&element, &was_read_write) in elements.as_slice().iter().zip(&previous_read_write_states) {
            invalidate_after_read_write_state_change(main_thread, element, was_read_write);
        }
    });
}

/// https://html.spec.whatwg.org/multipage/interaction.html#making-entire-documents-editable:-the-designmode-idl-attribute
pub(super) fn set_design_mode(main_thread: &mut MainThread<'_>, document: NodeRef, design_mode: Utf16View<'_>) {
    // 1. Let value be the given value, converted to ASCII lowercase.

    // 2. If value is "on" and this's design mode enabled is false, then:
    if design_mode.eq_ignore_ascii_case("on") && !is_in_editable_subtree(main_thread, document) {
        // 1. Set this's design mode enabled to true.
        set_design_mode_enabled(main_thread, document, true);
        // 2. Reset this's active range's start and end boundary points to be at the start of this.
        if let Some(selection) = get_selection(document) {
            let _ = selection.collapse(main_thread, Some(document), 0);
            update_layout(main_thread, document, UpdateLayoutReason::DocumentSetDesignMode);
        }
        // 3. Run the focusing steps for this's document element, if non-null.
        if let Some(document_element) = document_element(document) {
            run_focusing_steps_for(main_thread, document_element);
        }
    }
    // 3. If value is "off", then set this's design mode enabled to false.
    else if design_mode.eq_ignore_ascii_case("off") {
        set_design_mode_enabled(main_thread, document, false);
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#design-mode-enabled
fn set_design_mode_enabled(main_thread: &mut MainThread<'_>, document: NodeRef, enabled: bool) {
    if is_in_editable_subtree(main_thread, document) == enabled {
        return;
    }

    // Design mode makes the whole document editable.
    if document.document_core().accessibility_interested() {
        document_accessibility::forget_records(document);
    }

    change_editability(main_thread, document, |main_thread| {
        document.read(main_thread).core().set_in_editable_subtree(enabled);
        set_needs_repaint_and_hit_test(main_thread, document);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_is_editable_or_editing_host(node: EntryNode<'_>) -> bool {
    let (main_thread, node) = node.enter();
    may_be_editable_or_editing_host(&main_thread, node) && is_editable_or_editing_host(&main_thread, node)
}
