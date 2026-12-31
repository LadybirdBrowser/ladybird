/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Moving and extending the selection of a document as the user asks for it, by a character, a word, a line and so on.

use core::cmp::Ordering;

use super::changes;
use crate::css::css_enums::keyword;
use crate::css::css_pixels::CssPixels;
use crate::css::property_metadata::property_id;
use crate::dom::editability::{editing_host, is_editable_or_editing_host};
use crate::dom::flat_tree::Document;
use crate::dom::hooks::{DIRECTIONALITY_LTR, DIRECTIONALITY_RTL};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::range::{RelativeBoundaryPointPosition, position_of_boundary_point};
use crate::editing::algorithms::{BoundaryPoint, resolved_keyword};
use crate::editing::deletion::backspace_start_point;
use crate::editing::visible_position::VisiblePosition;
use crate::html::directionality::{directionality, text_node_directionality};
use crate::html::key_input::InputEventsTargetMovement;
use crate::selection::caret_navigation::{
    CharacterArrowStep, SelectionAlteration, SelectionDirection, SelectionGranularity, character_arrow_origin,
    character_arrow_step, selection_runs_opposite,
};
use crate::selection::core::{SelectionCore, get_selection, selection_focus_is_downstream, selection_object_of};
use crate::stage::MayRunScript;
use crate::stage::{MainThread, OnMainThread};

const DOWNSTREAM: u8 = 0;
const UPSTREAM: u8 = 1;

fn affinity_of(position: &VisiblePosition) -> u8 {
    if position.is_downstream() { DOWNSTREAM } else { UPSTREAM }
}

fn offset_usize(offset: u32) -> usize {
    offset as usize
}

pub fn modify_character_visually(
    cx: impl OnMainThread,
    selection: &SelectionCore,
    alteration: SelectionAlteration,
    left: bool,
) {
    let mut main_thread = MayRunScript::of(cx);
    let Some((focus, offset)) = selection.composed_focus_point(&main_thread) else {
        return;
    };
    let downstream = selection.focus_affinity() == DOWNSTREAM;
    let mut caret = (focus, offset_usize(offset), downstream);
    let move_caret = alteration == SelectionAlteration::Move && selection.is_composed_collapsed(&main_thread);
    if move_caret {
        caret = character_arrow_origin(&mut main_thread, caret);
    }
    let base = if caret.0.is_element() {
        focus
    } else {
        editing_host(&main_thread, caret.0).unwrap_or(caret.0)
    };
    let rtl = resolved_keyword(&mut main_thread, base, property_id::DIRECTION) == Some(keyword::RTL);
    let forward = left == rtl;
    let step = if move_caret {
        character_arrow_step(&mut main_thread, caret, rtl, forward)
    } else if alteration == SelectionAlteration::Move
        && let Some((start, end)) = selection.composed_points(&main_thread)
        && selection_runs_opposite(&mut main_thread, start, end, rtl, false)
    {
        Some(CharacterArrowStep::Reverse)
    } else {
        None
    };
    let forward = match step {
        Some(CharacterArrowStep::Position { node, offset, upstream }) => {
            if selection.collapse(&mut main_thread, Some(node), offset).is_ok() {
                selection.set_focus_affinity(if upstream { UPSTREAM } else { DOWNSTREAM });
                changes::selection_moved_by_user(&mut main_thread, selection.document(), true);
            }
            return;
        }
        Some(CharacterArrowStep::Reverse) => !forward,
        None => forward,
    };
    let direction = if forward {
        SelectionDirection::Forward
    } else {
        SelectionDirection::Backward
    };
    modify(
        &mut main_thread,
        selection.document(),
        alteration,
        direction,
        SelectionGranularity::Character,
    );
}

// INTEROP: The web editing specifications do not define caret navigation in enough detail to implement it directly.
//          This follows the architecture used by other engines: compute a visual caret destination without changing
//          the selection, then apply that result as a single selection mutation. Keeping movement policy here also
//          prevents platform key handling and DOM Selection mutation from accumulating layout-specific special cases.

/// Moves the selection of `document`, or extends it, as `alteration` says, by `granularity` in `direction`.
///
/// Allocates, and can run script, as a selection that moves into another editing host focuses it.
pub(crate) fn modify(
    main_thread: &mut MayRunScript<'_>,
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
    let Some((focus, focus_offset)) = selection.composed_focus_point(main_thread) else {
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

    let is_collapsed = selection.is_composed_collapsed(main_thread);
    let mut canonical_anchor = None;
    let destination =
        if alteration == SelectionAlteration::Move && granularity == SelectionGranularity::Character && !is_collapsed {
            let Some((start, end)) = selection.composed_points(main_thread) else {
                return;
            };
            let end_is_shown_first = Document::ordering_selection_between(main_thread, start.0, end.0)
                .compare(start, end)
                == Some(Ordering::Greater);
            let (node, offset) = if (direction == SelectionDirection::Forward) == end_is_shown_first {
                start
            } else {
                end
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
        let Some(anchor) = canonical_anchor.or_else(|| selection.composed_anchor_point(main_thread)) else {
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
    changes::selection_moved_by_user(main_thread, document, alteration == SelectionAlteration::Move);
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
    main_thread: &mut MayRunScript<'_>,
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

/// Selects the contents of the editing host of the selection of `document`.
///
/// Allocates, and can run script, as a selection that moves into another editing host focuses it.
pub(crate) fn select_all(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let Some(selection) = selection_object_of(document) else {
        return;
    };
    let Some((focus, focus_offset)) = selection.focus_point(main_thread) else {
        return;
    };
    let is_downstream = selection.focus_affinity() == DOWNSTREAM;
    select_all_around(
        main_thread,
        document,
        (focus, offset_usize(focus_offset), is_downstream),
    );
}

/// Selects the contents of `host`, wherever the selection is, as the Select All user action does.
///
/// Allocates, and can run script, as select_all() does.
pub(crate) fn select_all_in_editing_host(main_thread: &mut MayRunScript<'_>, host: NodeRef) {
    select_all_around(main_thread, host.document(), (host, 0, true));
}

/// Selects the contents of the editing host that `position` is in: a node, an offset, and whether it is downstream.
fn select_all_around(main_thread: &mut MayRunScript<'_>, document: NodeRef, position: (NodeRef, usize, bool)) {
    // INTEROP: Select All in an editing host uses its first and last rendered caret positions, rather than parent
    // boundaries around the host's child list. Reuse document-boundary navigation so keyboard movement and selection
    // expose the same DOM endpoints around styled text, empty blocks, and atomic inline content.
    let Some(selection) = selection_object_of(document) else {
        return;
    };
    let origin = VisiblePosition::create_in_document(main_thread, document, position);
    let move_to_boundary = |main_thread: &mut MayRunScript<'_>, direction| {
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
    changes::selection_moved_by_user(main_thread, document, true);
}

/// The range that deleting from the collapsed selection at `start` in `document`, in `direction` by `granularity`,
/// would delete, which the input events of the deletion target, if it stays within `host`, the editing host of
/// `start`.
pub(crate) fn collapsed_deletion_target(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    host: NodeRef,
    start: BoundaryPoint,
    direction: SelectionDirection,
    granularity: SelectionGranularity,
) -> Option<(BoundaryPoint, BoundaryPoint)> {
    let downstream = granularity != SelectionGranularity::LineBoundary || selection_focus_is_downstream(document);
    let origin =
        VisiblePosition::create_in_document(main_thread, document, (start.0, offset_usize(start.1), downstream));
    let is_equal_to_origin = |main_thread: &MainThread<'_>, destination: &VisiblePosition| {
        let (node, offset) = destination.deep_equivalent();
        let (origin_node, origin_offset) = origin.deep_equivalent();
        position_of_boundary_point(
            (node.read(main_thread), offset),
            (origin_node.read(main_thread), origin_offset),
        ) == RelativeBoundaryPointPosition::Equal
    };
    let mut destination = origin.move_(main_thread, SelectionAlteration::Extend, direction, granularity, None);
    if matches!(
        granularity,
        SelectionGranularity::ParagraphBoundary | SelectionGranularity::LineBoundary
    ) && destination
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
        if let Some(step) = &destination
            && step.boundary() == start
            && step.is_downstream() != origin.is_downstream()
        {
            destination = step.move_by_character(main_thread, direction);
        }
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

/// https://w3c.github.io/selection-api/#dom-selection-modify
/// NB: Steps 1 to 4 ran in the bindings, which pass the index of the direction among "forward", "backward", "left" and
///     "right", and that of the granularity among "character", "word", "line" and "lineboundary".
pub fn modify_by_granularity(
    cx: impl OnMainThread,
    selection: &SelectionCore,
    move_selection: bool,
    direction: u8,
    granularity: u8,
) {
    let mut main_thread = MayRunScript::of(cx);
    let (focus, _) = selection
        .composed_focus_point(&main_thread)
        .expect("the selection is not empty");

    // 5. Let effectiveDirection be backwards.
    let mut effective_direction = SelectionDirection::Backward;

    // 6. If direction is ASCII case-insensitive match with "forward", set effectiveDirection to forwards.
    if direction == 0 {
        effective_direction = SelectionDirection::Forward;
    }

    // Inline base direction of this selection's focus.
    let focus_directionality = if focus.class_id().is_a(NodeClassId::Text) {
        text_node_directionality(&main_thread, focus).unwrap_or(DIRECTIONALITY_LTR)
    } else if focus.is_element() {
        directionality(&mut main_thread, focus)
    } else {
        DIRECTIONALITY_LTR
    };

    // 7. If direction is ASCII case-insensitive match with "right" and inline base direction of this selection's focus is ltr, set effectiveDirection to forwards.
    if direction == 3 && focus_directionality == DIRECTIONALITY_LTR {
        effective_direction = SelectionDirection::Forward;
    }

    // 8. If direction is ASCII case-insensitive match with "left" and inline base direction of this selection's focus is rtl, set effectiveDirection to forwards.
    if direction == 2 && focus_directionality == DIRECTIONALITY_RTL {
        effective_direction = SelectionDirection::Forward;
    }

    // 9. Set this selection's direction to effectiveDirection.
    // NOTE: This is handled by calls to move_offset_to_* later on

    // 10. If alter is ASCII case-insensitive match with "extend", set this selection's focus to the location as if the user had requested to extend selection by granularity.
    // 11. Otherwise, set this selection's focus and anchor to the location as if the user had requested to move selection by granularity.
    let alteration = if move_selection {
        SelectionAlteration::Move
    } else {
        SelectionAlteration::Extend
    };
    let granularity = [
        SelectionGranularity::Character,
        SelectionGranularity::Word,
        SelectionGranularity::Line,
        SelectionGranularity::LineBoundary,
    ][usize::from(granularity)];
    modify(
        &mut main_thread,
        selection.document(),
        alteration,
        effective_direction,
        granularity,
    );
}
