/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Scheduling the items of a list to be numbered again, as the tree under its list owner changes.

use super::element::Element;
use super::node_class::NodeClassId;
use super::node_ref::NodeRef;
use super::node_ref::RawNodeRef;
use super::slots::assigned_node;
use super::slots::assigned_node_count;
use super::slots::is_slot;
use crate::editing::algorithms::is_li;
use crate::html::offset_parent::flat_tree_parent_element;
use crate::stage::MainThread;

unsafe extern "C" {
    fn web_dom_document_schedule_list_item_renumber(document: RawNodeRef, list_owner: RawNodeRef);
    /// Whether the items of `list_owner` count forward on a counter of its own that nothing after the last item reads.
    fn web_dom_element_numbers_list_items_forward_for_themselves(list_owner: RawNodeRef) -> bool;
}

fn schedule_list_item_renumber(_: &mut MainThread<'_>, list_owner: NodeRef) {
    // SAFETY: The nodes are live.
    unsafe { web_dom_document_schedule_list_item_renumber(list_owner.document(), list_owner) };
}

fn is_list_owner(node: NodeRef) -> bool {
    let class = node.class_id();
    class.is_a(NodeClassId::HTMLOListElement)
        || class.is_a(NodeClassId::HTMLUListElement)
        || class.is_a(NodeClassId::HTMLMenuElement)
}

/// The list owner of `element`, if it has one.
// NB: A list item's list is a flat tree ancestor, as layout builds the list from the flat tree.
fn list_owner_of(element: NodeRef) -> Option<NodeRef> {
    core::iter::successors(flat_tree_parent_element(element), |&ancestor| {
        flat_tree_parent_element(ancestor)
    })
    .find(|&ancestor| is_list_owner(ancestor))
}

fn final_direct_list_item_does_not_renumber_existing_content(_: &mut MainThread<'_>, list_item: NodeRef) -> bool {
    let Some(list_owner) = list_item.parent().filter(|&parent| is_list_owner(parent)) else {
        return false;
    };
    if core::iter::successors(list_item.next_sibling(), |sibling| sibling.next_sibling())
        .any(|sibling| sibling.is_element())
    {
        return false;
    }
    // SAFETY: The element is live.
    unsafe { web_dom_element_numbers_list_items_forward_for_themselves(list_owner) }
}

/// Schedules the renumbering of the list of the list owner of `element`, if it has one.
pub(crate) fn schedule_for_list_owner(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if let Some(list_owner) = list_owner_of(element) {
        schedule_list_item_renumber(main_thread, list_owner);
    }
}

/// Schedules the renumbering that inserting `list_item`, an li element, causes.
pub(super) fn schedule_for_insertion(main_thread: &mut MainThread<'_>, list_item: NodeRef) {
    // Appending to a forward counter does not change any existing counter value.
    if !final_direct_list_item_does_not_renumber_existing_content(main_thread, list_item) {
        schedule_for_list_owner(main_thread, list_item);
    }
}

fn is_list_item(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    is_li(element)
        || element
            .read(main_thread)
            .as_element()
            .and_then(Element::installed_style)
            .is_some_and(|style| style.computed_values().display().is_list_item())
}

// NB: The items a list holds are those below it in the flat tree, which layout builds lists from: those in the shadow
//     tree of a host, and those assigned to a slot that has assigned nodes, in place of its own children.
fn flat_tree_descendants_hold_list_item(main_thread: &MainThread<'_>, parent: NodeRef) -> bool {
    let holds_list_item = |node: NodeRef| {
        node.is_element()
            && (is_list_item(main_thread, node) || flat_tree_descendants_hold_list_item(main_thread, node))
    };
    if is_slot(parent) && assigned_node_count(parent) != 0 {
        return (0..assigned_node_count(parent)).any(|index| holds_list_item(assigned_node(parent, index)));
    }
    parent.shadow_root().unwrap_or(parent).children().any(holds_list_item)
}

/// Schedules the renumbering that removing `node` causes, which still stands where it did, and answers whether there
/// is any.
pub(super) fn schedule_for_removal(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    if !node.is_element() {
        return false;
    }
    // A removed list item can renumber the list-item counter for its list owner's whole list. Removing the final item
    // from a forward counter does not change any surviving counter value.
    if is_list_item(main_thread, node) && !final_direct_list_item_does_not_renumber_existing_content(main_thread, node)
    {
        schedule_for_list_owner(main_thread, node);
        return true;
    }
    // OPTIMIZATION: Only a shadow host or a slot can have flat tree descendants without DOM children.
    if node.first_child().is_none() && node.shadow_root().is_none() && !is_slot(node) {
        return false;
    }

    // An element in a list that holds list items renumbers the list as removing each of them would.
    let Some(list_owner) = list_owner_of(node) else {
        return false;
    };
    if !flat_tree_descendants_hold_list_item(main_thread, node) {
        return false;
    }
    schedule_list_item_renumber(main_thread, list_owner);
    true
}
