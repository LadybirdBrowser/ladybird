/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The selection that the user makes with the pointer, as the used value of `user-select` constrains it.

use crate::css::css_enums::user_select;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::is_before;
use crate::editing::clipboard::used_user_select_of_node;
use crate::selection::core::get_selection;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The used value of `user-select` on `node`, which the steps only read of an element.
fn used_value(main_thread: &MainThread<'_>, node: NodeRef) -> u8 {
    used_user_select_of_node(main_thread, node)
}

fn is_contain_element(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    node.is_element() && used_value(main_thread, node) == user_select::CONTAIN
}

fn is_inclusive_ancestor_of(main_thread: &MainThread<'_>, node: NodeRef, other: NodeRef) -> bool {
    node.read(main_thread).is_inclusive_ancestor_of(other.read(main_thread))
}

fn length(main_thread: &MainThread<'_>, node: NodeRef) -> usize {
    node.read(main_thread).length()
}

/// Sets the selection of the document of `anchor` from `anchor` to `focus`, where the used value of `user-select` at
/// the place the selection is made is `user_select`, as that value allows.
/// https://drafts.csswg.org/css-ui/#propdef-user-select
pub(crate) fn set_user_selection(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    anchor: (NodeRef, usize),
    focus: (NodeRef, usize),
    mut user_select: u8,
) {
    let (mut anchor_node, mut anchor_offset) = anchor;
    let (mut focus_node, mut focus_offset) = focus;

    let move_focus_before_node = |node: NodeRef, focus_node: &mut NodeRef, focus_offset: &mut usize| -> bool {
        let Some(parent) = node.parent() else {
            return false;
        };
        *focus_node = parent;
        *focus_offset = node.read(main_thread).index();
        true
    };

    let move_focus_after_node = |node: NodeRef, focus_node: &mut NodeRef, focus_offset: &mut usize| -> bool {
        let Some(parent) = node.parent() else {
            return false;
        };
        *focus_node = parent;
        *focus_offset = node.read(main_thread).index() + 1;
        true
    };

    // https://drafts.csswg.org/css-ui/#valdef-user-select-contain
    // NB: This is clamping the focus node to any node with user-select: contain that stands between it and the anchor
    //     node.
    if focus_node != anchor_node {
        // UAs must not allow a selection which is started in this element to be extended outside of this element.
        let mut potential_contain_node = anchor_node;

        // NB: The way we do this is searching up the tree from the anchor, to find 'this element', i.e. its nearest
        //     contain ancestor. We stop the search early when we reach an element that contains both the anchor and
        //     the focus node, as this means they are inside the same contain element, or not in a contain element at
        //     all. This takes care of the "selection trying to escape from a contain" case.
        while !is_contain_element(main_thread, potential_contain_node)
            && let Some(parent) = potential_contain_node.parent()
            && !is_inclusive_ancestor_of(main_thread, potential_contain_node, focus_node)
        {
            potential_contain_node = parent;
        }

        if is_contain_element(main_thread, potential_contain_node)
            && !is_inclusive_ancestor_of(main_thread, potential_contain_node, focus_node)
        {
            if is_before(focus_node, potential_contain_node) {
                focus_offset = 0;
            } else {
                focus_offset = length(main_thread, potential_contain_node);
            }
            focus_node = potential_contain_node;
            // NB: Prevents this from being handled again further down
            user_select = user_select::CONTAIN;
        } else {
            // A selection started outside of this element must not end in this element. If the user attempts to create
            // such a selection, the UA must instead end the selection range at the element boundary.

            // NB: This branch takes care of the "selection trying to intrude into a contain" case. This is done by
            //     searching up the tree from the focus node, to see if there is a contain element between it and the
            //     common ancestor that also includes the anchor. We stop once reaching target_node, which is the common
            //     ancestor identified in step 1. If target_node wasn't a common ancestor, we would not be here.
            let target_node = potential_contain_node;
            potential_contain_node = focus_node;
            while !is_contain_element(main_thread, potential_contain_node)
                && let Some(parent) = potential_contain_node.parent()
                && potential_contain_node != target_node
            {
                potential_contain_node = parent;
            }
            if is_contain_element(main_thread, potential_contain_node)
                && !is_inclusive_ancestor_of(main_thread, potential_contain_node, anchor_node)
            {
                let moved = if is_before(potential_contain_node, anchor_node) {
                    move_focus_after_node(potential_contain_node, &mut focus_node, &mut focus_offset)
                } else {
                    move_focus_before_node(potential_contain_node, &mut focus_node, &mut focus_offset)
                };
                if !moved {
                    return;
                }
                // NB: Prevents this from being handled again further down
                user_select = user_select::CONTAIN;
            }
        }
    }

    match user_select {
        user_select::NONE => {
            // https://drafts.csswg.org/css-ui/#valdef-user-select-none

            // The UA must not allow selections to be started in this element.
            if anchor_node == focus_node {
                return;
            }

            // A selection started outside of this element must not end in this element. If the user attempts to create
            // such a selection, the UA must instead end the selection range at the element boundary.
            while let Some(parent) = focus_node.parent()
                && used_value(main_thread, parent) == user_select::NONE
            {
                focus_node = parent;
            }
            let moved = if is_before(focus_node, anchor_node) {
                let none_element = focus_node;
                move_focus_after_node(none_element, &mut focus_node, &mut focus_offset)
            } else {
                move_focus_before_node(focus_node, &mut focus_node, &mut focus_offset)
            };
            if !moved {
                return;
            }
        }
        user_select::ALL => {
            // https://drafts.csswg.org/css-ui/#valdef-user-select-all

            // The content of the element must be selected atomically: If a selection would contain part of the
            // element, then the selection must contain the entire element including all its descendants. If the
            // element is selected and the used value of 'user-select' on its parent is 'all', then the parent must be
            // included in the selection, recursively.
            while let Some(parent) = focus_node.parent()
                && used_value(main_thread, parent) == user_select::ALL
            {
                if anchor_node == focus_node {
                    anchor_node = parent;
                }
                focus_node = parent;
            }

            if focus_node == anchor_node {
                if anchor_offset > focus_offset {
                    anchor_offset = length(main_thread, focus_node);
                    focus_offset = 0;
                } else {
                    anchor_offset = 0;
                    focus_offset = length(main_thread, focus_node);
                }
            } else if is_before(focus_node, anchor_node) {
                focus_offset = 0;
            } else {
                focus_offset = length(main_thread, focus_node);
            }
        }
        // NB: Contain is handled at the start of this function. Text imposes no constraint on the selection.
        //     https://drafts.csswg.org/css-ui/#valdef-user-select-text
        //     A used value is never auto.
        _ => {}
    }

    let Some(selection) = get_selection(document) else {
        return;
    };
    // NB: An offset beyond the length of its node fails, as the caller of setBaseAndExtent() would see an
    //     IndexSizeError, and leaves the selection alone.
    let (Ok(anchor_offset), Ok(focus_offset)) = (u32::try_from(anchor_offset), u32::try_from(focus_offset)) else {
        return;
    };
    let _ = selection.set_base_and_extent(main_thread, (anchor_node, anchor_offset), (focus_node, focus_offset));
}

/// See [`set_user_selection`], for C++.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread. Runs no script.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_selection_set_user_selection(
    document: &NodeCell,
    anchor_node: &NodeCell,
    anchor_offset: usize,
    focus_node: &NodeCell,
    focus_offset: usize,
    user_select: u8,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let [document, anchor_node, focus_node] =
        [document, anchor_node, focus_node].map(|cell| unsafe { NodeRef::from_cell(cell, &main_thread) });
    set_user_selection(
        &mut main_thread,
        document,
        (anchor_node, anchor_offset),
        (focus_node, focus_offset),
        user_select,
    );
}
