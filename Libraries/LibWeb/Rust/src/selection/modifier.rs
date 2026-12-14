/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Moving and extending the selection of a document as the user asks for it, by a character, a word, a line and so on.

use crate::css::css_pixels::CssPixels;
use crate::dom::editability::{editing_host, is_editable_or_editing_host};
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::range::{RelativeBoundaryPointPosition, position_of_boundary_point};
use crate::editing::algorithms::{BoundaryPoint, EditingBoundaryPoint};
use crate::editing::deletion::backspace_start_point;
use crate::editing::visible_position::VisiblePosition;
use crate::html::key_input::InputEventsTargetMovement;
use crate::selection::caret_navigation::{SelectionAlteration, SelectionDirection, SelectionGranularity};
use crate::selection::core::{get_selection, selection_object_of};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

const DOWNSTREAM: u8 = 0;
const UPSTREAM: u8 = 1;

fn affinity_of(position: &VisiblePosition) -> u8 {
    if position.is_downstream() { DOWNSTREAM } else { UPSTREAM }
}

fn offset_usize(offset: u32) -> usize {
    offset as usize
}

// INTEROP: The web editing specifications do not define caret navigation in enough detail to implement it directly.
//          This follows the architecture used by other engines: compute a visual caret destination without changing
//          the selection, then apply that result as a single selection mutation. Keeping movement policy here also
//          prevents platform key handling and DOM Selection mutation from accumulating layout-specific special cases.

/// Moves the selection of `document`, or extends it, as `alteration` says, by `granularity` in `direction`.
///
/// Allocates, and can run script, as a selection that moves into another editing host focuses it.
pub(crate) fn modify(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    alteration: SelectionAlteration,
    direction: SelectionDirection,
    granularity: SelectionGranularity,
) {
    let Some(selection) = selection_object_of(document) else {
        return;
    };
    if selection.range().is_none() {
        return;
    }
    let Some((focus, focus_offset)) = selection.focus_point(main_thread) else {
        return;
    };
    let focus_affinity = selection.focus_affinity();
    let origin = VisiblePosition::create_in_document(
        main_thread,
        document,
        (focus, offset_usize(focus_offset), focus_affinity == DOWNSTREAM),
    );

    // INTEROP: Major engines remember a preferred inline-axis position across consecutive Up/Down operations. Without
    // this state, traversing a short line permanently shifts the caret column for every subsequent line. Any other
    // change of the selection forgets it, but a move that leaves the caret where it was keeps it.
    let mut preferred_inline_coordinate = selection.preferred_inline_coordinate().map(CssPixels::from_raw);
    let is_vertical_movement = matches!(granularity, SelectionGranularity::Line | SelectionGranularity::Page);
    if is_vertical_movement && preferred_inline_coordinate.is_none() {
        preferred_inline_coordinate = origin.inline_coordinate(main_thread);
    }

    let is_collapsed = selection.is_collapsed_steps(main_thread);
    let mut canonical_anchor = None;
    let destination =
        if alteration == SelectionAlteration::Move && granularity == SelectionGranularity::Character && !is_collapsed {
            let Some((start, end)) = selection.points(main_thread) else {
                return;
            };
            let (node, offset) = if direction == SelectionDirection::Forward {
                end
            } else {
                start
            };
            Some(VisiblePosition::create_in_document(
                main_thread,
                document,
                (node, offset_usize(offset), true),
            ))
        } else {
            if alteration == SelectionAlteration::Extend && is_collapsed {
                canonical_anchor = origin.canonical_boundary_for_extension(main_thread, direction);
            }
            origin.move_(
                main_thread,
                alteration,
                direction,
                granularity,
                preferred_inline_coordinate,
            )
        };

    let Some(destination) = destination else {
        return;
    };

    let destination_boundary = destination.boundary();
    if alteration == SelectionAlteration::Move
        && is_collapsed
        && destination_boundary == (focus, focus_offset)
        && affinity_of(&destination) == focus_affinity
    {
        return;
    }
    // Apply exactly one selection mutation after navigation has produced a complete destination. In particular, do
    // not use Selection itself as scratch state while walking across DOM nodes or painted lines.
    // NB: The boundary points come from the navigation, which ran no script, so the selection change throws nothing.
    if alteration == SelectionAlteration::Move {
        let Ok(()) = selection.collapse(main_thread, Some(destination_boundary.0), destination_boundary.1) else {
            return;
        };
    } else {
        let Some(anchor) = canonical_anchor.or_else(|| selection.anchor_point(main_thread)) else {
            return;
        };
        let Ok(()) = selection.set_base_and_extent(main_thread, anchor, destination_boundary) else {
            return;
        };
    }
    selection.set_focus_affinity(affinity_of(&destination));
    if is_vertical_movement {
        selection.set_preferred_inline_coordinate(preferred_inline_coordinate.map(CssPixels::raw_value));
    }
    hooks::selection_moved_by_user(main_thread, document, alteration == SelectionAlteration::Move);
}

/// Whether the selection of `document` lets the user move its cursor in an editing host, collapsing it where `collapse`
/// says so.
fn selection_allows_navigation(main_thread: &MainThread<'_>, document: NodeRef, collapse: bool) -> bool {
    // In order for navigation to happen inside an editing host, the document must have a selection,
    let Some(selection) = get_selection(document) else {
        return false;
    };

    // and the focus node must be a text node or an element directly housing the caret (e.g. an empty line),
    let Some((focus, _)) = selection.focus_point(main_thread) else {
        return false;
    };
    if !focus.class_id().is_a(NodeClassId::Text) && !focus.is_element() {
        return false;
    }

    // and if we're performing collapsed navigation (i.e. moving the caret), the focus node must be editable.
    !collapse || is_editable_or_editing_host(main_thread, focus)
}

/// Moves the selection of `document` as the user moves the cursor of its editing host with `movement`, collapsing it
/// or extending it as `collapse` says.
///
/// Allocates, and can run script, as a selection that moves into another editing host focuses it.
pub(crate) fn move_editing_host_cursor(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    movement: InputEventsTargetMovement,
    collapse: bool,
) {
    use InputEventsTargetMovement as Movement;
    use SelectionDirection::{Backward, Forward};
    use SelectionGranularity as Granularity;
    let (direction, granularity) = match movement {
        Movement::Start | Movement::StartOfCurrentLine => (Backward, Granularity::LineBoundary),
        Movement::End | Movement::EndOfCurrentLine => (Forward, Granularity::LineBoundary),
        Movement::StartOfParagraph => (Backward, Granularity::ParagraphBoundary),
        Movement::EndOfParagraph => (Forward, Granularity::ParagraphBoundary),
        Movement::LeftEndOfLine => (Backward, Granularity::PhysicalLineBoundary),
        Movement::RightEndOfLine => (Forward, Granularity::PhysicalLineBoundary),
        Movement::StartOfDocument => (Backward, Granularity::DocumentBoundary),
        Movement::EndOfDocument => (Forward, Granularity::DocumentBoundary),
        Movement::PreviousPage => (Backward, Granularity::Page),
        Movement::NextPage => (Forward, Granularity::Page),
        Movement::NextCharacter => (Forward, Granularity::Character),
        Movement::PreviousCharacter => (Backward, Granularity::Character),
        Movement::NextWord => (Forward, Granularity::Word),
        Movement::PreviousWord => (Backward, Granularity::Word),
        Movement::NextLine => (Forward, Granularity::Line),
        Movement::PreviousLine => (Backward, Granularity::Line),
    };
    let allowed = if granularity == Granularity::Line {
        get_selection(document).is_some()
    } else {
        selection_allows_navigation(main_thread, document, collapse)
    };
    if !allowed {
        return;
    }
    let alteration = if collapse {
        SelectionAlteration::Move
    } else {
        SelectionAlteration::Extend
    };
    modify(main_thread, document, alteration, direction, granularity);
}

/// Selects the contents of the editing host of the selection of `document`, as the Select All user action does.
///
/// Allocates, and can run script, as a selection that moves into another editing host focuses it.
pub(crate) fn select_all(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // INTEROP: Select All in an editing host uses its first and last rendered caret positions, rather than parent
    // boundaries around the host's child list. Reuse document-boundary navigation so keyboard movement and selection
    // expose the same DOM endpoints around styled text, empty blocks, and atomic inline content.
    let Some(selection) = selection_object_of(document) else {
        return;
    };
    let Some((focus, focus_offset)) = selection.focus_point(main_thread) else {
        return;
    };

    let origin = VisiblePosition::create_in_document(
        main_thread,
        document,
        (
            focus,
            offset_usize(focus_offset),
            selection.focus_affinity() == DOWNSTREAM,
        ),
    );
    let move_to_boundary = |main_thread: &mut MainThread<'_>, direction| {
        origin.move_(
            main_thread,
            SelectionAlteration::Move,
            direction,
            SelectionGranularity::DocumentBoundary,
            None,
        )
    };
    let Some(start) = move_to_boundary(main_thread, SelectionDirection::Backward) else {
        return;
    };
    let Some(end) = move_to_boundary(main_thread, SelectionDirection::Forward) else {
        return;
    };

    // NB: The boundary points come from the navigation, which ran no script, so the selection change throws nothing.
    let Ok(()) = selection.set_base_and_extent(main_thread, start.boundary(), end.boundary()) else {
        return;
    };
    selection.set_preferred_inline_coordinate(None);
    hooks::selection_moved_by_user(main_thread, document, true);
}

/// The range that deleting from the collapsed selection at `start` in `document`, in `direction` by `granularity`,
/// would delete, which the input events of the deletion target, if it stays within `host`, the editing host of
/// `start`.
fn collapsed_deletion_target(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    host: NodeRef,
    start: BoundaryPoint,
    direction: SelectionDirection,
    granularity: SelectionGranularity,
) -> Option<(BoundaryPoint, BoundaryPoint)> {
    let origin = VisiblePosition::create_in_document(main_thread, document, (start.0, offset_usize(start.1), true));
    let is_equal_to_origin = |main_thread: &MainThread<'_>, destination: &VisiblePosition| {
        let (node, offset) = destination.deep_equivalent();
        let (origin_node, origin_offset) = origin.deep_equivalent();
        position_of_boundary_point(
            (node.read(main_thread), offset),
            (origin_node.read(main_thread), origin_offset),
        ) == RelativeBoundaryPointPosition::Equal
    };
    let mut destination = origin.move_(main_thread, SelectionAlteration::Extend, direction, granularity, None);
    // NB: Only deleting a hard line forward deletes by a paragraph boundary.
    if granularity == SelectionGranularity::ParagraphBoundary
        && destination
            .as_ref()
            .is_none_or(|destination| is_equal_to_origin(main_thread, destination))
    {
        destination = origin.move_(
            main_thread,
            SelectionAlteration::Extend,
            direction,
            SelectionGranularity::Character,
            None,
        );
    }
    let destination = destination?;
    if is_equal_to_origin(main_thread, &destination) {
        return None;
    }
    let boundary = destination.boundary();
    if editing_host(main_thread, boundary.0) != Some(host) {
        return None;
    }
    let (target_start, target_end) = match (direction, granularity) {
        (SelectionDirection::Backward, SelectionGranularity::Character) => {
            (backspace_start_point(main_thread, boundary, start), start)
        }
        (SelectionDirection::Backward, _) => (boundary, start),
        (SelectionDirection::Forward, _) => (start, boundary),
    };
    let position = position_of_boundary_point(
        (target_start.0.read(main_thread), target_start.1),
        (target_end.0.read(main_thread), target_end.1),
    );
    (position == RelativeBoundaryPointPosition::Before).then_some((target_start, target_end))
}

/// Moves the selection of `document`, or extends it, as `alteration` says, by `granularity` in `direction`.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_selection_modify(
    document: &NodeCell,
    alteration: SelectionAlteration,
    direction: SelectionDirection,
    granularity: SelectionGranularity,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    modify(&mut main_thread, document, alteration, direction, granularity);
}

/// Selects the contents of the editing host of the selection of `document`, as the Select All user action does.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_selection_select_all(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    select_all(&mut main_thread, document);
}

/// The start and the end of the range a deletion targets, as C++ receives them, only by pointer.
#[repr(C)]
pub struct DeletionTargetRange {
    pub start: EditingBoundaryPoint,
    pub end: EditingBoundaryPoint,
}

/// Writes the range that deleting from the collapsed selection at (`start`, `start_offset`) in `document`, in
/// `direction` by `granularity`, would delete to `out`, and answers whether there is one that stays within `host`, the
/// editing host of `start`. Runs no script.
///
/// # Safety
///
/// The document and the nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_collapsed_deletion_target_range(
    document: &NodeCell,
    host: &NodeCell,
    start: &NodeCell,
    start_offset: u32,
    direction: SelectionDirection,
    granularity: SelectionGranularity,
    out: &mut DeletionTargetRange,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document and the nodes are live.
    let (document, host, start) = unsafe {
        (
            NodeRef::from_cell(document, &main_thread),
            NodeRef::from_cell(host, &main_thread),
            NodeRef::from_cell(start, &main_thread),
        )
    };
    let Some((target_start, target_end)) = collapsed_deletion_target(
        &mut main_thread,
        document,
        host,
        (start, start_offset),
        direction,
        granularity,
    ) else {
        return false;
    };
    *out = DeletionTargetRange {
        start: EditingBoundaryPoint::of(target_start),
        end: EditingBoundaryPoint::of(target_end),
    };
    true
}
