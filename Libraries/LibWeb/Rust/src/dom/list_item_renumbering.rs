/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021-2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Numbering the items of a list again, as the tree under its list owner changes.

use core::cell::Cell;
use core::cell::OnceCell;
use core::cell::RefCell;
use std::collections::HashSet;

use libgc_api::Trace;

use super::abstract_element::AbstractElement;
use super::entry_node::EntryNode;
use super::layout_invalidation::LayoutTreeUpdateReason;
use super::layout_invalidation::has_display_contents;
use super::layout_invalidation::set_needs_layout_tree_update;
use super::node_class::NodeClassId;
use super::node_core::NodePointer;
use super::node_ref::NodeRef;
use super::queries::flat_tree_parent;
use super::rare_extras::ensure_rare_extras;
use super::rare_extras::rare_extras;
use super::rooted_nodes::with_rooted_nodes;
use super::slots::assigned_node;
use super::slots::assigned_node_count;
use super::slots::is_slot;
use super::slots::uses_document_style_sheets;
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::selector::PseudoElementType;
use crate::css::style::scope_sheets::layout_node_arena_host;
use crate::css::style::scope_sheets::list_style_type_depends_on_counter_value;
use crate::css::style::scope_sheets::style_scope_of;
use crate::css::style::style_nodes::node_for_style_node;
use crate::editing::algorithms::is_li;
use crate::html::offset_parent::flat_tree_parent_element;
use crate::layout::counters::style_resets_forward_list_item_counter;
use crate::layout::node_data::FfiNodeIdentity;
use crate::layout::tree_update_marks::render_state_layout_tree_update_marks_need_build;
use crate::render_state::BegunRead;
use crate::stage::MainThread;

#[derive(Default)]
struct ListItemRenumbers {
    pending: RefCell<HashSet<NodePointer>>,
    /// The list owners with boxes that keep stale `list-item` counter values, as none of them showed one.
    stale: RefCell<HashSet<NodePointer>>,
    /// Whether a layout tree build showed a counter value inside a list of `stale`.
    stale_counter_rendered: Cell<bool>,
}

#[derive(Default)]
pub(crate) struct ListItemRenumbersField(OnceCell<Box<ListItemRenumbers>>);

// SAFETY: Visits the elements of both sets by value, which pins them, so that the pointers the sets find them by stay
//         valid.
unsafe impl Trace for ListItemRenumbersField {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(renumbers) = self.0.get() else {
            return;
        };
        // SAFETY: The collector traces while the main thread is stopped, and the main thread never stops while it
        //         changes the sets, as nothing it calls with them borrowed allocates.
        let (pending, stale) = unsafe { (&*renumbers.pending.as_ptr(), &*renumbers.stale.as_ptr()) };
        for &list_owner in pending.iter().chain(stale) {
            // SAFETY: The element is live, as the sets keep it alive.
            visitor.visit(unsafe { NodeRef::from_pointer(list_owner) });
        }
    }
}

fn list_item_renumbers<'a>(document: NodeRef) -> Option<&'a ListItemRenumbers> {
    rare_extras(document)?
        .rarer()?
        .list_item_renumbers
        .0
        .get()
        .map(|renumbers| &**renumbers)
}

fn ensure_list_item_renumbers<'a>(main_thread: &mut MainThread<'_>, document: NodeRef) -> &'a ListItemRenumbers {
    ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .list_item_renumbers
        .0
        .get_or_init(Box::default)
}

fn schedule_list_item_renumber(main_thread: &mut MainThread<'_>, list_owner: NodeRef) {
    ensure_list_item_renumbers(main_thread, list_owner.document())
        .pending
        .borrow_mut()
        .insert(list_owner.pointer());
}

pub(super) fn has_pending_list_item_renumbers(document: NodeRef) -> bool {
    list_item_renumbers(document).is_some_and(|renumbers| !renumbers.pending.borrow().is_empty())
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_has_pending_list_item_renumbers(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    has_pending_list_item_renumbers(document)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_has_stale_list_item_counters(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    list_item_renumbers(document).is_some_and(|renumbers| !renumbers.stale.borrow().is_empty())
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

fn after_pseudo_element_depends_on_list_item_counter(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    installed_pseudo_element_style(main_thread, element, PseudoElementType::After).is_some_and(|style| {
        style.display().is_list_item() || style.shows_list_item_counter() || style.defines_list_item_counter()
    })
}

fn installed_style<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<ComputedValuesView<'a>> {
    let element = AbstractElement {
        element,
        pseudo_element: None,
    };
    Some(element.installed_style(main_thread)?.computed_values())
}

fn installed_pseudo_element_style<'a>(
    main_thread: &'a MainThread<'_>,
    element: NodeRef,
    pseudo_element: PseudoElementType,
) -> Option<ComputedValuesView<'a>> {
    let pseudo_element = AbstractElement {
        element,
        pseudo_element: Some(pseudo_element as u8),
    };
    Some(pseudo_element.installed_style(main_thread)?.computed_values())
}

/// Whether the items of `list_owner` count forward on a counter of its own that nothing after the last item reads.
fn numbers_list_items_forward_for_themselves(main_thread: &MainThread<'_>, list_owner: NodeRef) -> bool {
    !after_pseudo_element_depends_on_list_item_counter(main_thread, list_owner)
        && installed_style(main_thread, list_owner).is_some_and(style_resets_forward_list_item_counter)
}

fn final_direct_list_item_does_not_renumber_existing_content(main_thread: &MainThread<'_>, list_item: NodeRef) -> bool {
    let Some(list_owner) = list_item.parent().filter(|&parent| is_list_owner(parent)) else {
        return false;
    };
    if core::iter::successors(list_item.next_sibling(), |sibling| sibling.next_sibling())
        .any(|sibling| sibling.is_element())
    {
        return false;
    }
    numbers_list_items_forward_for_themselves(main_thread, list_owner)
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
    is_li(element) || installed_style(main_thread, element).is_some_and(|style| style.display().is_list_item())
}

// NB: The items a list holds are those below it in the flat tree, which layout builds lists from: those in the shadow
//     tree of a host, and those assigned to a slot that has assigned nodes, in place of its own children.
fn any_flat_tree_child_element(parent: NodeRef, matches: impl Fn(NodeRef) -> bool) -> bool {
    let matches = |node: NodeRef| node.is_element() && matches(node);
    if is_slot(parent) && assigned_node_count(parent) != 0 {
        return (0..assigned_node_count(parent)).any(|index| matches(assigned_node(parent, index)));
    }
    parent.shadow_root().unwrap_or(parent).children().any(matches)
}

fn flat_tree_descendants_hold_list_item(main_thread: &MainThread<'_>, parent: NodeRef) -> bool {
    any_flat_tree_child_element(parent, |element| {
        is_list_item(main_thread, element) || flat_tree_descendants_hold_list_item(main_thread, element)
    })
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

fn marker_string_depends_on_counter_value(element: NodeRef, style: ComputedValuesView<'_>, read: &BegunRead) -> bool {
    if style.list_style_image_is_set() {
        return false;
    }
    let scope = style_scope_of(element);
    let scope = if scope.is_shadow_root() && uses_document_style_sheets(scope) {
        element.document()
    } else {
        scope
    };
    let list_style_type = style
        .inherited_list()
        .list_style_type
        .data()
        .expect("list-style-type has a value");
    list_style_type_depends_on_counter_value(scope, read, list_style_type)
}

fn subtree_renders_list_item_counters(
    main_thread: &MainThread<'_>,
    ancestor: NodeRef,
    read: &BegunRead,
    items_renumber_with_walked_owner: bool,
) -> bool {
    any_flat_tree_child_element(ancestor, |element| {
        let Some(style) = installed_style(main_thread, element) else {
            return false;
        };
        if style.display().is_none() {
            return false;
        }
        let pseudo_element_style =
            |pseudo_element| installed_pseudo_element_style(main_thread, element, pseudo_element);
        let marker_style = pseudo_element_style(PseudoElementType::Marker);
        if [
            Some(style),
            pseudo_element_style(PseudoElementType::Before),
            pseudo_element_style(PseudoElementType::After),
            marker_style,
        ]
        .into_iter()
        .flatten()
        .any(ComputedValuesView::shows_list_item_counter)
        {
            return true;
        }
        if items_renumber_with_walked_owner
            && style.display().is_list_item()
            && marker_style.is_none_or(ComputedValuesView::content_keyword_is_normal)
            && marker_string_depends_on_counter_value(element, style, read)
        {
            return true;
        }
        subtree_renders_list_item_counters(
            main_thread,
            element,
            read,
            items_renumber_with_walked_owner && !is_list_owner(element),
        )
    })
}

fn list_item_renumber_affects_rendered_content(
    main_thread: &MainThread<'_>,
    list_owner: NodeRef,
    read: &BegunRead,
) -> bool {
    after_pseudo_element_depends_on_list_item_counter(main_thread, list_owner)
        || subtree_renders_list_item_counters(main_thread, list_owner, read, true)
}

pub(super) fn process_pending_list_item_renumbers(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    read: &BegunRead,
) {
    if !has_pending_list_item_renumbers(document) {
        return;
    }
    let renumbers = ensure_list_item_renumbers(main_thread, document);
    with_rooted_nodes(main_thread, |main_thread, pending| {
        for list_owner in renumbers.pending.take() {
            // SAFETY: The set kept the element alive, and nothing collects before the list roots it.
            pending.push(unsafe { NodeRef::from_pointer(list_owner) });
        }
        for index in 0..pending.len() {
            let list_owner = pending.get(index);
            // NB: A list that moved to another document since has new boxes made there, and `read` reaches only the
            //     render state of this document.
            if !list_owner.is_connected() || list_owner.document() != document {
                renumbers.stale.borrow_mut().remove(&list_owner.pointer());
                continue;
            }
            if list_item_renumber_affects_rendered_content(main_thread, list_owner, read) {
                set_needs_layout_tree_update(main_thread, list_owner, LayoutTreeUpdateReason::ListItemCounters);
                renumbers.stale.borrow_mut().remove(&list_owner.pointer());
            } else {
                renumbers.stale.borrow_mut().insert(list_owner.pointer());
            }
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_process_pending_list_item_renumbers(document: EntryNode<'_>, read: &BegunRead) {
    let (mut main_thread, document) = document.enter();
    process_pending_list_item_renumbers(&mut main_thread, document, read);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_did_render_list_item_counter_value(element: EntryNode<'_>) {
    let (_, element) = element.enter();
    let Some(renumbers) = list_item_renumbers(element.document()) else {
        return;
    };
    let stale = renumbers.stale.borrow();
    if renumbers.stale_counter_rendered.get() || stale.is_empty() {
        return;
    }
    // NB: A list item's list is a flat tree ancestor, as layout builds the list from the flat tree.
    if core::iter::successors(Some(element), |&ancestor| flat_tree_parent_element(ancestor))
        .any(|ancestor| stale.contains(&ancestor.pointer()))
    {
        renumbers.stale_counter_rendered.set(true);
    }
}

/// A tree build that kept the boxes of a list whose `list-item` values a change moved left them with the values they
/// had, as none of them showed one. A box built later that shows one inside the list is built from those.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_did_leave_list_item_counters_stale(list_owner: EntryNode<'_>) {
    let (mut main_thread, list_owner) = list_owner.enter();
    ensure_list_item_renumbers(&mut main_thread, list_owner.document())
        .stale
        .borrow_mut()
        .insert(list_owner.pointer());
}

fn reconcile_stale_list_item_counters_after_tree_build(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    rebuilt_roots: &[FfiNodeIdentity],
) -> bool {
    let Some(renumbers) = list_item_renumbers(document) else {
        return false;
    };
    if renumbers.stale.borrow().is_empty() {
        renumbers.stale_counter_rendered.set(false);
        return false;
    }

    // A subtree the build made whole, holding no box the tree had, has re-resolved the counters sets of any stale
    // owner inside it, and an owner that has left the document renders nothing.
    let rebuilt_roots: HashSet<NodeRef> = rebuilt_roots
        .iter()
        .filter_map(|root| {
            if root.is_document {
                Some(document)
            } else {
                node_for_style_node(document, root.style_node)
            }
        })
        .collect();
    renumbers.stale.borrow_mut().retain(|&list_owner| {
        // SAFETY: The set keeps the element alive.
        let list_owner = unsafe { NodeRef::from_pointer(list_owner) };
        list_owner.is_connected()
            && !core::iter::successors(Some(list_owner), |&node| flat_tree_parent(node))
                .any(|node| rebuilt_roots.contains(&node))
    });

    if !renumbers.stale_counter_rendered.take() || renumbers.stale.borrow().is_empty() {
        return false;
    }
    with_rooted_nodes(main_thread, |main_thread, stale| {
        for list_owner in renumbers.stale.take() {
            // SAFETY: The set kept the element alive, and nothing collects before the list roots it.
            stale.push(unsafe { NodeRef::from_pointer(list_owner) });
        }
        for index in 0..stale.len() {
            set_needs_layout_tree_update(main_thread, stale.get(index), LayoutTreeUpdateReason::ListItemCounters);
        }
    });
    true
}

/// # Safety
///
/// `rebuilt_roots` must point at `rebuilt_roots_length` identities.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_document_reconcile_stale_list_item_counters_after_tree_build(
    document: EntryNode<'_>,
    rebuilt_roots: *const FfiNodeIdentity,
    rebuilt_roots_length: usize,
) -> bool {
    let (mut main_thread, document) = document.enter();
    // SAFETY: Guaranteed by the caller.
    let rebuilt_roots = unsafe { ak::slice_from_raw_parts(rebuilt_roots, rebuilt_roots_length) };
    reconcile_stale_list_item_counters_after_tree_build(&mut main_thread, document, rebuilt_roots)
}

/// Whether a pending layout tree build may mark a list whose item counters are stale, in a way that reaches the boxes of
/// the elements `inherited_from` names, innermost first. A build that shows a counter value in such a list has the list
/// built again (see reconcile_stale_list_item_counters_after_tree_build()). No mark tells that ahead of the build, so
/// the proof that layout makes for a read cannot see it.
pub(super) fn pending_tree_build_may_reconcile_stale_list_above(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    inherited_from: &[u32],
) -> bool {
    let Some(renumbers) = list_item_renumbers(document) else {
        return false;
    };
    let stale = renumbers.stale.borrow();
    if stale.is_empty()
        || !layout_node_arena_host(document, false)
            .is_some_and(|host| render_state_layout_tree_update_marks_need_build(host))
    {
        return false;
    }
    // NB: A read that the committed layout answers leaves the build pending, so the next read checks the lists again.
    //     A document with more such lists than this lays out.
    const MOST_STALE_LISTS_A_READ_CHECKS: usize = 16;
    if stale.len() > MOST_STALE_LISTS_A_READ_CHECKS {
        return true;
    }
    let names = |inherited_from: &[u32], element: NodeRef| {
        element
            .style_node_id()
            .is_some_and(|style_node| inherited_from.contains(&style_node.raw()))
    };
    stale.iter().any(|&list_owner| {
        // SAFETY: The set keeps the element alive.
        let list_owner = unsafe { NodeRef::from_pointer(list_owner) };
        // The build makes the box of the list again.
        if names(inherited_from, list_owner) {
            return true;
        }
        // The build plans the child list of the nearest box above the list again.
        core::iter::successors(flat_tree_parent_element(list_owner), |&ancestor| {
            flat_tree_parent_element(ancestor)
        })
        .find(|&ancestor| !has_display_contents(main_thread, ancestor))
        .is_some_and(|box_above| names(&inherited_from[1..], box_above))
    })
}
