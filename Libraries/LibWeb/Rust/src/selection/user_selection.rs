/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The selection that the user makes with the pointer, as the used value of `user-select` constrains it.

use core::cmp::Ordering;

use ak::Utf16StringUnits;

use crate::css::css_enums::{positioning, user_select};
use crate::dom::flat_tree::{BoundaryPlace, Document, FlatTree};
use crate::dom::node_ref::NodeRef;
use crate::dom::range::{RangeCell, range_boundary_points};
use crate::dom::slots::{assigned_node, assigned_node_count, is_slot};
use crate::dom::user_select::{contains_selection, user_select_used_value};
use crate::selection::caret_navigation::mouse_paragraph_bounds;
use crate::selection::core::get_selection;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

fn length(main_thread: &MainThread<'_>, node: NodeRef) -> usize {
    node.read(main_thread).length()
}

/// Whether `node` starts before `place` in `tree`.
fn starts_before<T: FlatTree>(tree: T, node: T::Node, place: &BoundaryPlace<T::Node>) -> bool {
    let start = BoundaryPlace::in_flat_tree(tree, node, 0, tree.first_dom_child(node));
    start.compare(tree, place) == Some(Ordering::Less)
}

/// Whether a drag of the user's that hits a box in `position` leaves the selection as it is.
///
/// AD-HOC: The spec ends a selection that a user drags into a user-select: none element at that element's boundary.
///         But over the empty part of an absolutely positioned user-select: none box, the selection stays as it is:
///         Such a box can cover text that it comes after in the tree, as an overlay, and its boundary would then
///         take the selection over all of that text.
///         https://drafts.csswg.org/css-ui/#valdef-user-select-none
pub(crate) fn is_unselectable_overlay(
    is_text_fragment: bool,
    position: u8,
    used_user_select: impl FnOnce() -> u8,
) -> bool {
    !is_text_fragment
        && matches!(position, positioning::ABSOLUTE | positioning::FIXED)
        && used_user_select() == user_select::NONE
}

/// An element with `user-select: contain` that has only one of the anchor and the focus of a selection in it.
pub(crate) enum ContainElement<N> {
    AroundAnchor(N),
    AroundFocus(N),
}

/// The element with `user-select: contain` that limits a selection from `anchor` to `focus`, if any: the innermost one
/// that the selection would leave, or else the innermost one that it would enter.
/// https://drafts.csswg.org/css-ui/#valdef-user-select-contain
pub(crate) fn contain_element_between<T: FlatTree>(
    tree: T,
    anchor: T::Node,
    focus: T::Node,
    is_contain_element: impl Fn(T::Node) -> bool,
) -> Option<ContainElement<T::Node>> {
    let ancestors_of = |node| tree.inclusive_ancestors(node).collect::<Vec<_>>();
    let (around_anchor, around_focus) = (ancestors_of(anchor), ancestors_of(focus));
    let shared = around_anchor
        .iter()
        .rev()
        .zip(around_focus.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let innermost_in = |ancestors: &[T::Node]| {
        let unshared = &ancestors[..ancestors.len() - shared];
        unshared.iter().copied().find(|&node| is_contain_element(node))
    };
    innermost_in(&around_anchor)
        .map(ContainElement::AroundAnchor)
        .or_else(|| innermost_in(&around_focus).map(ContainElement::AroundFocus))
}

/// The outermost node that `user-select: none` keeps a focus in `focus` out of, and whether the focus goes after it
/// rather than before it, on the side that faces `anchor`. Where that node is in another tree than a focus and an
/// anchor that share one, it is the slot that shows the focus there, whose edges are in their tree too.
/// https://drafts.csswg.org/css-ui/#valdef-user-select-none
pub(crate) fn unselectable_node_around<T: FlatTree>(
    tree: T,
    focus: T::Node,
    anchor: &BoundaryPlace<T::Node>,
    is_unselectable_element: impl Fn(T::Node) -> bool,
) -> (T::Node, bool) {
    // NB: The element can hold the shadow tree that the focus is in, or be the slot it is in, but can't hold the anchor
    //     as well then.
    let element_around = |node| {
        let parent = tree.parent(node)?;
        let holds_anchor = || tree.inclusive_ancestors(anchor.container).any(|node| node == parent);
        (tree.dom_parent(node) == Some(parent) || !holds_anchor()).then_some(parent)
    };
    let root_of = |node| core::iter::successors(Some(node), |&node| tree.dom_parent(node)).last();
    let is_in_tree_of_focus = |node| root_of(node) == root_of(focus);
    let mut outermost = focus;
    let mut slot = None;
    while let Some(element) = element_around(outermost).filter(|&element| is_unselectable_element(element)) {
        if is_in_tree_of_focus(outermost) && !is_in_tree_of_focus(element) {
            slot = Some(element);
        }
        outermost = element;
    }
    if is_in_tree_of_focus(anchor.container) && !is_in_tree_of_focus(outermost) {
        outermost = slot.unwrap_or(outermost);
    }
    (outermost, starts_before(tree, outermost, anchor))
}

/// The boundary point at the start or end of the nodes assigned to the slot that `node` is, or that is its only child and
/// shown in it.
fn edge_of_assigned_nodes(main_thread: &MainThread<'_>, node: NodeRef, at_end: bool) -> Option<(NodeRef, usize)> {
    let only_child = node
        .first_child()
        .filter(|&child| child.next_sibling().is_none() && Document::Selectable.parent(child) == Some(node));
    let slot = [Some(node), only_child]
        .into_iter()
        .flatten()
        .find(|&node| is_slot(node))?;
    let last = assigned_node_count(slot).checked_sub(1)?;
    Some(edge_of(
        main_thread,
        assigned_node(slot, if at_end { last } else { 0 }),
        at_end,
    ))
}

/// The boundary point at the start or end of what `node` shows in the flat tree.
fn edge_of(main_thread: &MainThread<'_>, node: NodeRef, at_end: bool) -> (NodeRef, usize) {
    // NB: The boundary points in a slot are around its fallback content. Those in an element that only has a slot would
    //     give script a node of a shadow tree, which can be closed, for a selection of nodes outside of it.
    if let Some(edge) = edge_of_assigned_nodes(main_thread, node, at_end) {
        return edge;
    }

    // NB: The boundary points in a host without children are all the same one.
    let shadow_root = node.shadow_root().filter(|root| {
        Document::Selectable.first_dom_child(node).is_none() && !root.is_user_agent_internal_shadow_root()
    });
    let node = shadow_root.unwrap_or(node);
    (node, if at_end { length(main_thread, node) } else { 0 })
}

/// Sets the selection of the document of `anchor` from `anchor` to `focus`, where the used value of `user-select` at
/// the place the selection is made is `user_select`, as that value allows.
/// https://drafts.csswg.org/css-ui/#propdef-user-select
pub(crate) fn set_user_selection(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    anchor: (NodeRef, usize),
    focus: (NodeRef, usize),
    mut user_select: u8,
) {
    // NB: The anchor can be in a tree that left the document since, or in the internals of a form control.
    if !Document::Selectable.has_both(anchor.0, focus.0) {
        return;
    }

    let (mut anchor_node, mut anchor_offset) = anchor;
    let (mut focus_node, mut focus_offset) = focus;
    let place_of = |(node, offset): (NodeRef, usize)| {
        BoundaryPlace::of_boundary_point(Document::Selectable, (node, offset as u32))
    };
    let anchor_place = place_of(anchor);

    let boundary_beside = |node: NodeRef, after: bool| {
        // NB: The range that script sees is collapsed where its ends are in different trees.
        if node.root() != anchor.0.root()
            && let Some(edge) = edge_of_assigned_nodes(main_thread, node, after)
        {
            return Some(edge);
        }
        Some((node.parent()?, node.read(main_thread).index() + usize::from(after)))
    };

    // https://drafts.csswg.org/css-ui/#valdef-user-select-contain
    // NB: This is clamping the focus node to any node with user-select: contain that stands between it and the anchor
    //     node.
    let contain_element = contain_element_between(Document::Selectable, anchor_node, focus_node, |node| {
        contains_selection(main_thread, node)
    });
    match contain_element {
        // UAs must not allow a selection which is started in this element to be extended outside of this element.
        Some(ContainElement::AroundAnchor(element)) => {
            let at_end = starts_before(Document::Selectable, element, &place_of(focus));
            (focus_node, focus_offset) = edge_of(main_thread, element, at_end);
            // NB: Prevents this from being handled again further down
            user_select = user_select::CONTAIN;
        }
        // A selection started outside of this element must not end in this element. If the user attempts to create
        // such a selection, the UA must instead end the selection range at the element boundary.
        Some(ContainElement::AroundFocus(element)) => {
            let goes_after = starts_before(Document::Selectable, element, &anchor_place);
            let Some(boundary) = boundary_beside(element, goes_after) else {
                return;
            };
            (focus_node, focus_offset) = boundary;
            // NB: Prevents this from being handled again further down
            user_select = user_select::CONTAIN;
        }
        None => {}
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
            let (none_element, goes_after) =
                unselectable_node_around(Document::Selectable, focus_node, &anchor_place, |element| {
                    user_select_used_value(main_thread, element) == user_select::NONE
                });
            let Some(boundary) = boundary_beside(none_element, goes_after) else {
                return;
            };
            (focus_node, focus_offset) = boundary;
        }
        user_select::ALL => {
            // https://drafts.csswg.org/css-ui/#valdef-user-select-all

            // The content of the element must be selected atomically: If a selection would contain part of the
            // element, then the selection must contain the entire element including all its descendants. If the
            // element is selected and the used value of 'user-select' on its parent is 'all', then the parent must be
            // included in the selection, recursively.
            while let Some(parent) = Document::Selectable.parent(focus_node)
                && user_select_used_value(main_thread, parent) == user_select::ALL
            {
                focus_node = parent;
            }

            let is_backwards = if Document::Selectable.is_inclusive_ancestor(focus_node, anchor_node) {
                let is_backwards = place_of(focus).compare(Document::Selectable, &anchor_place) == Some(Ordering::Less);
                (anchor_node, anchor_offset) = edge_of(main_thread, focus_node, is_backwards);
                is_backwards
            } else {
                starts_before(Document::Selectable, focus_node, &anchor_place)
            };
            (focus_node, focus_offset) = edge_of(main_thread, focus_node, !is_backwards);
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
pub(crate) fn line_bounds_in_text(main_thread: &MainThread<'_>, text: NodeRef, offset: usize) -> (usize, usize) {
    let units = text.read(main_thread).data().units();
    let (start, end) = line_bounds(&units, offset);
    (start, end + usize::from(end < units.len()))
}

/// The unit by which the selection that the user makes with the pointer grows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MouseSelectionGranularity {
    /// The word that the caller gives.
    Word,
    /// The line of the text, which newlines delimit, as in a text control.
    Line,
    /// The paragraph, which block nodes and <br> elements delimit.
    Paragraph,
}

/// The anchor and focus of the selection that the user makes from the `origin` range, the word, line or paragraph
/// where the selection started, to (`focus`, `focus_offset`) in a text node, by whole units of the granularity,
/// where `word` is the word at the focus. None where the focus can't be compared with the origin.
pub(crate) fn extend_by_granularity(
    main_thread: &mut MayRunScript<'_>,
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
        MouseSelectionGranularity::Paragraph => mouse_paragraph_bounds(main_thread, focus_node, focus_offset),
    };

    let ((origin_start, origin_start_offset), (origin_end, origin_end_offset)) =
        range_boundary_points(main_thread, origin);
    let (origin_start, origin_end) = (NodeRef::from(origin_start), NodeRef::from(origin_end));

    let origin_start = (origin_start, origin_start_offset);
    let origin_end = (origin_end, origin_end_offset);

    let tree = Document::ordering_selection_between(main_thread, origin_start.0, focus_node);

    // Determine cursor position relative to origin.
    Some(if tree.compare(focus, origin_start)? == Ordering::Less {
        // Cursor is before origin: select from origin end to current granule start.
        (origin_end, granule_start)
    } else if tree.compare(focus, origin_end)? == Ordering::Greater {
        // Cursor is after origin: select from origin start to current granule end.
        (origin_start, granule_end)
    } else {
        // Cursor is within origin: keep original granule selected.
        (origin_start, origin_end)
    })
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
