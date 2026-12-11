/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The selection that the user makes with the pointer, as the used value of `user-select` constrains it.

use ak::Utf16StringUnits;

use crate::css::css_enums::user_select;
use crate::dom::node::{Node, NodeCell};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, NullableNodeRef};
use crate::dom::queries::is_before;
use crate::dom::range::{
    RangeCell, RangeException, RelativeBoundaryPointPosition, compare_point, position_of_boundary_point,
    range_boundary_points,
};
use crate::editing::algorithms::paragraph_bounds_containing;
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

/// The bounds of the line around `offset` in `units`, which newlines delimit.
fn line_bounds(units: &Utf16StringUnits<'_>, offset: usize) -> (usize, usize) {
    let (length, is_newline): (usize, &dyn Fn(usize) -> bool) = match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            (units.len(), &|index| units[index] == b'\n')
        }
        Utf16StringUnits::Utf16(units) => (units.len(), &|index| units[index] == u16::from(b'\n')),
    };
    // NB: An offset past the end of the text is at its end.
    let offset = offset.min(length);
    let mut start = offset;
    while start != 0 && !is_newline(start - 1) {
        start -= 1;
    }
    let mut end = offset;
    while end < length && !is_newline(end) {
        end += 1;
    }
    (start, end)
}

/// The bounds of the line around (`text`, `offset`), which newlines in its data delimit.
fn line_bounds_in_text(main_thread: &MainThread<'_>, text: NodeRef, offset: usize) -> (usize, usize) {
    line_bounds(&text.read(main_thread).data().units(), offset)
}

/// The unit by which the selection that the user makes with the pointer grows.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum MouseSelectionGranularity {
    /// The word that the caller gives.
    Word,
    /// The line of the text, which newlines delimit, as in a text control.
    Line,
    /// The paragraph, which block nodes and <br> elements delimit.
    Paragraph,
}

/// The anchor and focus of a selection that grows by a granularity.
#[repr(C)]
pub struct GranularSelectionPoints {
    anchor: NullableNodeRef,
    anchor_offset: u32,
    focus: NullableNodeRef,
    focus_offset: u32,
}

/// The anchor and focus of the selection that the user makes from the `origin` range, the word, line or paragraph
/// where the selection started, to (`focus`, `focus_offset`) in a text node, by whole units of the granularity,
/// where `word` is the word at the focus. None where the focus can't be compared with the origin.
fn extend_by_granularity(
    main_thread: &mut MainThread<'_>,
    origin: &RangeCell,
    granularity: MouseSelectionGranularity,
    focus: (NodeRef, u32),
    word: ((NodeRef, u32), (NodeRef, u32)),
) -> Option<((NodeRef, u32), (NodeRef, u32))> {
    let (focus_node, focus_offset) = focus;
    let (granule_start, granule_end) = match granularity {
        MouseSelectionGranularity::Word => word,
        MouseSelectionGranularity::Line => {
            // For input/textarea, find line boundaries using newline characters.
            let (start, end) = line_bounds_in_text(main_thread, focus_node, focus_offset as usize);
            ((focus_node, start as u32), (focus_node, end as u32))
        }
        // For regular content, find paragraph boundaries using block elements.
        MouseSelectionGranularity::Paragraph => paragraph_bounds_containing(main_thread, focus_node, focus_offset),
    };

    let ((origin_start, origin_start_offset), (origin_end, origin_end_offset)) =
        range_boundary_points(main_thread, origin);
    let (origin_start, origin_end) = (NodeRef::from(origin_start), NodeRef::from(origin_end));

    // Determine cursor position relative to origin.
    let position = compare_point(main_thread, origin.core(), focus_node.read(main_thread), focus_offset);
    if position.exception != RangeException::None {
        return None;
    }
    Some(match position.value {
        // Cursor is before origin: select from origin end to current granule start.
        ..0 => ((origin_end, origin_end_offset), granule_start),
        // Cursor is after origin: select from origin start to current granule end.
        1.. => ((origin_start, origin_start_offset), granule_end),
        // Cursor is within origin: keep original granule selected.
        // NB: A word keeps the focus node, which the end of a word that runs on into other text nodes is not in.
        0 if granularity == MouseSelectionGranularity::Word => {
            ((origin_start, origin_start_offset), (focus_node, origin_end_offset))
        }
        0 => ((origin_start, origin_start_offset), (origin_end, origin_end_offset)),
    })
}

/// See [`extend_by_granularity`], for C++, which gives the word for the word granularity alone. Answers whether it
/// filled `points`.
///
/// # Safety
///
/// The range and nodes must be live, the focus must be a text node, and the call must be made on the main thread.
/// Runs no script.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments, reason = "the points of a selection")]
pub unsafe extern "C" fn rust_selection_extend_by_granularity(
    origin: &RangeCell,
    granularity: MouseSelectionGranularity,
    focus: &NodeCell,
    focus_offset: u32,
    word_start: Option<&NodeCell>,
    word_start_offset: u32,
    word_end: Option<&NodeCell>,
    word_end_offset: u32,
    points: &mut GranularSelectionPoints,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let node = |cell: &NodeCell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let focus = node(focus);
    debug_assert!(focus.class_id().is_a(NodeClassId::Text));
    let word = match (word_start, word_end) {
        (Some(start), Some(end)) => ((node(start), word_start_offset), (node(end), word_end_offset)),
        _ => ((focus, focus_offset), (focus, focus_offset)),
    };
    let Some(((anchor, anchor_offset), (focus, focus_offset))) =
        extend_by_granularity(&mut main_thread, origin, granularity, (focus, focus_offset), word)
    else {
        return false;
    };
    *points = GranularSelectionPoints {
        anchor: Some(anchor).into(),
        anchor_offset,
        focus: Some(focus).into(),
        focus_offset,
    };
    true
}

/// The bounds of the line around (`text`, `offset`), which newlines in its data delimit, for C++.
///
/// # Safety
///
/// The node must be a live text node, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_selection_line_bounds(
    text: &NodeCell,
    offset: usize,
    start: &mut usize,
    end: &mut usize,
) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let text = unsafe { NodeRef::from_cell(text, &main_thread) };
    (*start, *end) = line_bounds_in_text(&main_thread, text, offset);
}

/// Whether the focus of a selection that is extended from `anchor` takes the secondary boundary of a caret position
/// rather than its primary one, where the caret position is at an atomic or replaced box, which exposes both of its DOM
/// edges as possible caret positions.
fn focus_takes_secondary_boundary(
    anchor: (Node<'_>, u32),
    primary: (Node<'_>, u32),
    secondary: (Node<'_>, u32),
) -> bool {
    use RelativeBoundaryPointPosition::*;

    // When extending a selection, use the edge that keeps the new focus on the side of the box away from the existing
    // anchor.
    let anchor_root = anchor.0.shadow_including_root();
    if anchor_root != primary.0.shadow_including_root() || anchor_root != secondary.0.shadow_including_root() {
        return false;
    }

    let anchor_to_primary = position_of_boundary_point(anchor, primary);
    let anchor_to_secondary = position_of_boundary_point(anchor, secondary);
    let primary_to_secondary = position_of_boundary_point(primary, secondary);

    if anchor_to_primary == Before && anchor_to_secondary == Before {
        return primary_to_secondary == Before;
    }

    if anchor_to_primary == After && anchor_to_secondary == After {
        return primary_to_secondary != Before;
    }

    false
}

/// Whether the focus of a selection that is extended from (`anchor`, `anchor_offset`) takes the secondary boundary
/// (`secondary`, `secondary_offset`) of a caret position rather than its primary one (`primary`, `primary_offset`), for
/// C++.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_selection_focus_takes_secondary_boundary(
    anchor: &NodeCell,
    anchor_offset: u32,
    primary: &NodeCell,
    primary_offset: u32,
    secondary: &NodeCell,
    secondary_offset: u32,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live, and nothing changes the DOM while the token is borrowed.
    let [anchor, primary, secondary] =
        [anchor, primary, secondary].map(|cell| unsafe { Node::from_cell(cell, &main_thread) });
    focus_takes_secondary_boundary(
        (anchor, anchor_offset),
        (primary, primary_offset),
        (secondary, secondary_offset),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_bounds_stop_at_newlines() {
        let text = Utf16StringUnits::Ascii(b"one\ntwo\nthree");
        assert_eq!(line_bounds(&text, 5), (4, 7));
        assert_eq!(line_bounds(&text, 4), (4, 7));
        assert_eq!(line_bounds(&text, 3), (0, 3));
        assert_eq!(line_bounds(&text, 13), (8, 13));
        assert_eq!(line_bounds(&text, 99), (8, 13));
        let text: Vec<u16> = "a\u{e9}\nb".encode_utf16().collect();
        assert_eq!(line_bounds(&Utf16StringUnits::Utf16(&text), 1), (0, 2));
    }
}
