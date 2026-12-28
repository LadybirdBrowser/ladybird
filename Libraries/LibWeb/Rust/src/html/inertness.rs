/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The inertness of HTML elements, which their inert flags keep and the inert attribute and modal dialogs decide.
//! https://html.spec.whatwg.org/multipage/interaction.html#inert-subtrees

use std::collections::HashSet;

use crate::css::style::scope_sheets::has_content_blocker_sheet;
use crate::dom::document_highlights;
use crate::dom::element::as_element;
use crate::dom::element_core::ELEMENT_IS_INERT;
use crate::dom::hooks;
use crate::dom::hooks::InertnessStep;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::{flat_tree_parent, is_shadow_including_inclusive_descendant_of};
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::top_layer;
use crate::dom::tree::for_each_shadow_including_inclusive_descendant;
use crate::html::dialog;
use crate::html::presentational_hints::has_attribute;
use crate::stage::MainThread;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InertnessUpdate {
    InertAttributeChanged,
    InsertedOrMoved,
    Removed,
}

fn is_html_element(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLElement)
}

fn is_inert(element: NodeRef) -> bool {
    element.element_core().expect("an HTML element is an element").flags() & ELEMENT_IS_INERT != 0
}

fn has_inert_attribute(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    has_attribute(as_element(main_thread, element), ak::fly_string_raw!("inert"))
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#blocked-by-a-modal-dialog
// AD-HOC: HTML lets the topmost modal dialog block the document even when it isn't rendered. Skip one the
//         content blocker hides, since the user can't interact with it to get back to the page.
pub(crate) fn blocking_modal_dialog(document: NodeRef) -> Option<NodeRef> {
    modal_dialogs(document)
        .rev()
        .find(|&dialog| !dialog::hidden_by_content_blocker(dialog))
}

/// The modal dialogs in the top layer of `document`, with the topmost one last.
pub(super) fn modal_dialogs(document: NodeRef) -> impl DoubleEndedIterator<Item = NodeRef> {
    (0..top_layer::top_layer_len(document))
        .map(move |index| top_layer::top_layer_element(document, index))
        .filter(|&element| element.class_id().is_a(NodeClassId::HTMLDialogElement) && dialog::is_modal(element))
}

pub(super) fn content_blocker_may_change_visibility(dialog: NodeRef) -> bool {
    has_content_blocker_sheet(dialog.document())
        || dialog::hidden_by_content_blocker(dialog)
        || dialog.document().document_core().changed_by_content_blocker.get()
}

pub(crate) fn update_modal_visibility(main_thread: &mut MainThread<'_>, document: NodeRef) {
    if !modal_dialogs(document).any(content_blocker_may_change_visibility) {
        return;
    }
    let previous = blocking_modal_dialog(document);
    for dialog in modal_dialogs(document) {
        dialog::update_hidden_by_content_blocker(main_thread, dialog);
    }
    let current = blocking_modal_dialog(document);
    if current != previous {
        update_inertness(main_thread, document, current);
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#inert-subtrees
fn inherits_inertness(element: NodeRef, blocking_dialog: impl FnOnce() -> Option<NodeRef>) -> bool {
    // NB: Inertness passes down the flat tree, so an element a slot in the dialog shows escapes inertness with it.
    // OPTIMIZATION: The nearest HTML element above has its inertness worked out already, as update_inertness() visits
    //               shadow trees, and so slots, before the children of their hosts, and ancestors first.
    let mut node = flat_tree_parent(element);
    while let Some(current) = node {
        if is_html_element(current) {
            // NB: The blocking dialog itself escapes inertness. If the parent isn't inert
            //     there is nothing to escape, so we needn't search the top layer.
            return is_inert(current) && blocking_dialog() != Some(element);
        }
        node = flat_tree_parent(current);
    }
    element.is_connected() && blocking_dialog().is_some_and(|dialog| dialog != element)
}

fn should_be_inert(main_thread: &MainThread<'_>, element: NodeRef, blocking_modal_dialog: Option<NodeRef>) -> bool {
    has_inert_attribute(main_thread, element) || inherits_inertness(element, || blocking_modal_dialog)
}

fn inertness_changes_with_parent(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    blocking_dialog: impl FnOnce() -> Option<NodeRef>,
) -> bool {
    // NB: An element with the inert attribute stays inert wherever it goes. We only need to
    //     look for the attribute if the new parent would change the element's inertness.
    is_inert(element) != inherits_inertness(element, blocking_dialog) && !has_inert_attribute(main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#inert-subtrees
pub(crate) fn nearest_html_element_is_inert(node: NodeRef) -> bool {
    let mut current = Some(node);
    while let Some(node) = current {
        if is_html_element(node) {
            return is_inert(node);
        }
        // NB: A node connected to a document blocked by a modal dialog is inert, whether or not an HTML element is above
        //     it.
        if node.node_type() == NodeType::DOCUMENT_NODE {
            return dialog::document_is_blocked_by_a_modal_dialog(node);
        }
        current = node.parent_or_shadow_host();
    }
    false
}

pub(crate) fn update_inertness_after_modal_blocking_change(main_thread: &mut MainThread<'_>, dialog: NodeRef) {
    // NB: The top layer is up to date with the dialog's is modal flag, so the non-HTML nodes whose inertness the walk
    //     publishes read the same blocking dialog from it. The document element may be no HTML element, as in an SVG
    //     document, so the walk starts at the document.
    let document = dialog.document();
    update_inertness(main_thread, document, blocking_modal_dialog(document));
}

pub(crate) fn update_inertness_after_assigned_slot_change(
    main_thread: &mut MainThread<'_>,
    slottable: NodeRef,
    old_slot: Option<NodeRef>,
    new_slot: Option<NodeRef>,
) {
    update_modal_visibility(main_thread, slottable.document());

    // NB: Inertness passes down the flat tree, so a slottable takes the inertness of the slot it is assigned to, or of
    //     its host where it has none. The children of a slot are its fallback content, which is in the flat tree below
    //     the slot only while no slottable is assigned to it, so their inertness follows its assignment too.
    let blocking_dialog = blocking_modal_dialog(slottable.document());
    update_inertness_where_stale(main_thread, slottable, blocking_dialog);
    for slot in [old_slot, new_slot].into_iter().flatten() {
        let mut child = slot.first_child();
        while let Some(current) = child {
            update_inertness_where_stale(main_thread, current, blocking_dialog);
            child = current.next_sibling();
        }
    }
}

fn update_inertness_where_stale(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    blocking_modal_dialog: Option<NodeRef>,
) {
    // NB: Text takes the inertness of its flat tree parent when asked, but the paint facts it published keep it.
    if matches!(node.node_type(), NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE) {
        hooks::inertness_step(main_thread, node, InertnessStep::PublishDomPaintFacts);
        return;
    }
    if !node.is_element() {
        return;
    }
    // OPTIMIZATION: An HTML element whose inertness stays as it is keeps that of its flat tree descendants as it is too.
    if is_html_element(node) && is_inert(node) == should_be_inert(main_thread, node, blocking_modal_dialog) {
        return;
    }
    update_inertness(main_thread, node, blocking_modal_dialog);
}

fn update_inertness(main_thread: &mut MainThread<'_>, root: NodeRef, blocking_modal_dialog: Option<NodeRef>) {
    // NB: The nodes assigned to a slot in the walk are in the flat tree below it, but outside the walk where the
    //     walk starts in the shadow tree, so they are updated once the slot is. The walk visits them itself where it
    //     visits the slot's host.
    with_rooted_nodes(main_thread, |main_thread, hosts_outside_walk| {
        let mut any_changed = false;
        let mut walked_slots = HashSet::new();
        let mut seen_shadow_roots = HashSet::new();
        for_each_shadow_including_inclusive_descendant(root, &mut |node| {
            if !is_html_element(node) {
                hooks::inertness_step(main_thread, node, InertnessStep::PublishDomPaintFacts);
                return;
            }
            if node.class_id().is_a(NodeClassId::HTMLSlotElement) {
                walked_slots.insert(node);
                let shadow_root = node.root();
                if shadow_root.is_shadow_root()
                    && let Some(host) = shadow_root.host()
                    && seen_shadow_roots.insert(shadow_root)
                    && !is_shadow_including_inclusive_descendant_of(host, root)
                {
                    hosts_outside_walk.push(host);
                }
            }
            let is_inert_now = should_be_inert(main_thread, node, blocking_modal_dialog);
            if is_inert(node) != is_inert_now {
                node.element_core()
                    .expect("an HTML element is an element")
                    .set_flag(ELEMENT_IS_INERT, is_inert_now);
                any_changed = true;
                hooks::inertness_step(main_thread, node, InertnessStep::PublishDomPaintFacts);
            }
        });
        if any_changed {
            document_highlights::inertness_changed(main_thread, root.document());
        }
        for index in 0..hosts_outside_walk.len() {
            let mut child = hosts_outside_walk.get(index).first_child();
            while let Some(current) = child {
                if current.assigned_slot().is_some_and(|slot| walked_slots.contains(&slot)) {
                    update_inertness_where_stale(main_thread, current, blocking_modal_dialog);
                }
                child = current.next_sibling();
            }
        }
    });
    let document = root.document();
    hooks::inertness_step(main_thread, document, InertnessStep::KeyboardScrollEditabilityChanged);
}

pub(crate) fn inertness_may_have_changed(main_thread: &mut MainThread<'_>, element: NodeRef, update: InertnessUpdate) {
    let blocking_dialog = core::cell::LazyCell::new(|| blocking_modal_dialog(element.document()));
    let needs_update = match update {
        // https://html.spec.whatwg.org/multipage/interaction.html#the-inert-attribute
        // The inert attribute is a boolean attribute that indicates, by its presence, that the element and all its flat
        // tree descendants which don't otherwise escape inertness (such as modal dialogs) are to be made inert by the
        // user agent.
        InertnessUpdate::InertAttributeChanged => true,
        // OPTIMIZATION: The inserted descendants of an element that this update reached already have the inertness they
        //               should, so they skip the walk over their own subtrees.
        // NB: The element's inertness follows the flat tree, where a slot can place it inside a modal dialog its DOM
        //     ancestors are outside of, so it is compared with what it should be rather than with its DOM parent's.
        InertnessUpdate::InsertedOrMoved => inertness_changes_with_parent(main_thread, element, || *blocking_dialog),
        // NB: The topmost inert element of the removed subtree that has no inert attribute took its inertness from where
        //     it was, or from a modal dialog, which no longer blocks it. The removing steps of the document element find
        //     no HTML element above it either.
        InertnessUpdate::Removed => {
            is_inert(element)
                && !has_inert_attribute(main_thread, element)
                && !element
                    .parent_or_shadow_host()
                    .is_some_and(nearest_html_element_is_inert)
        }
    };
    if needs_update {
        update_inertness(main_thread, element, *blocking_dialog);
    }
}
