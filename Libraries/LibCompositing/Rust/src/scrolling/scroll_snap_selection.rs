/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Scroll snap position selection over geometry that has already been collected from layout, so that the same selection runs on the main thread and in the compositor process. Everything here is in CSS pixels.

use super::{SnapAreaIdentity, SnapDestination, SnappedAreas};
use crate::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels};
use ak::math;

/// The values of the scroll-snap-align and scroll-snap-type properties that reach here, in the order the CSS enums
/// declare them; the recorder writes them as bytes and the main thread checks the two stay in step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum SnapAlign {
    #[default]
    None,
    Start,
    End,
    Center,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum SnapStrictness {
    #[default]
    None,
    Proximity,
    Mandatory,
}

// The box a snap area belongs to, which identifies the area across relayouts and across processes. A node's unique ID
// is never reused, so an area removed from the document keeps an identity no live area ever takes again and is no
// longer a snap area the container can be returned to.
impl SnapAreaIdentity {
    pub fn is_valid(&self) -> bool {
        self.node_id.0 != 0
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SnapAxes {
    pub x: bool,
    pub y: bool,
}

impl SnapAxes {
    pub fn is_empty(self) -> bool {
        !self.x && !self.y
    }
}

/// https://drafts.csswg.org/css-scroll-snap-1/#scroll-snap-area
#[derive(Default)]
pub struct SnapAreaGeometry {
    pub identity: SnapAreaIdentity,
    /// The transformed border box in the snap container's coordinate space, with the scroll margin added.
    pub rect: CssPixelRect,
    /// The alignment along each physical axis, resolved from the writing mode it applies in.
    pub align_x: SnapAlign,
    pub align_y: SnapAlign,
    pub always_stop: bool,
}

/// https://drafts.csswg.org/css-scroll-snap-1/#scroll-snap-container
pub struct SnapContainerGeometry {
    /// https://drafts.csswg.org/css-scroll-snap-1/#scroll-padding
    pub snapport: CssPixelRect,
    pub min_scroll_offset: CssPixelPoint,
    pub max_scroll_offset: CssPixelPoint,
    pub strictness: SnapStrictness,
    pub axes: SnapAxes,
    pub horizontal_writing_mode: bool,
}

impl Default for SnapContainerGeometry {
    fn default() -> Self {
        Self {
            snapport: Default::default(),
            min_scroll_offset: Default::default(),
            max_scroll_offset: Default::default(),
            strictness: SnapStrictness::None,
            axes: Default::default(),
            horizontal_writing_mode: true,
        }
    }
}

/// A closed range of scroll offsets that are all valid snap positions.
#[derive(Default)]
pub struct CoveringRange {
    pub start: CssPixels,
    pub end: CssPixels,
}

/// A candidate scroll offset in one axis, produced by aligning a snap area with the snapport.
#[derive(Default)]
pub struct SnapPositionCandidate {
    pub offset: CssPixels,
    pub area: SnapAreaIdentity,
    /// The open range of scroll offsets in the container's other axis at which the snap area overlaps the snapport.
    pub cross_axis_visible_range_start: CssPixels,
    pub cross_axis_visible_range_end: CssPixels,
    pub always_stop: bool,
    /// The alignment of the snap area in this axis.
    pub align: SnapAlign,
    /// The scroll offsets at which the snapport's start and end edges meet the snap area's start and end edges, as if
    /// the scroll container could scroll without limit.
    pub area_offset_start: CssPixels,
    pub area_offset_end: CssPixels,
    /// The size of the snapport in this axis.
    pub snapport_size: CssPixels,
    /// The scroll offsets the scroll container can reach in this axis.
    pub min_offset: CssPixels,
    pub max_offset: CssPixels,
}

#[derive(Default)]
pub struct SnapAxisCandidates {
    pub x_candidates: Vec<SnapPositionCandidate>,
    pub y_candidates: Vec<SnapPositionCandidate>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum SnapSelectionStrategyType {
    /// An absolute scroll, or any other operation with only an intended end position.
    #[default]
    EndPosition,
    /// A relative scroll with only an intended direction, such as a mouse wheel step or an arrow key press.
    Direction,
    /// A relative scroll with both an intended direction and end position, such as scrollBy().
    EndPositionAndDirection,
}

/// https://drafts.csswg.org/css-scroll-snap-1/#scroll-types
#[derive(Default)]
pub struct SnapSelectionStrategy {
    pub r#type: SnapSelectionStrategyType,
    /// The scroll offset the operation travels from; a snap position with `scroll-snap-stop: always` must not be
    /// passed over on the way from there to the selected snap position.
    pub start_offset: Option<CssPixelPoint>,
    /// The net offset change the operation's input produced; an axis the operation did not travel in selects no snap
    /// position.
    pub displacement: CssPixelPoint,
    /// Snap positions short of this offset in the direction of travel are not selected; it defaults to the start
    /// offset.
    pub starting_positions_boundary: Option<CssPixelPoint>,
    /// Whether the operation scrolls by a page, which prefers the snap positions that travel no more than a page.
    pub is_page_scroll: bool,
}

// The snap areas a scroll container is snapped to in each axis, so that it can be re-snapped to those same snap areas
// after a content change.
impl SnappedAreas {
    pub fn is_empty(&self) -> bool {
        self.x.is_empty() && self.y.is_empty()
    }
}

/// The selection a scroll makes in one axis.
#[derive(Default)]
pub struct SnapAxisSelection {
    pub destination: CssPixels,
    pub start: CssPixels,
    pub direction: CssPixels,
    pub starting_positions_boundary: Option<CssPixels>,
    /// The least and most distance from the start that the snap positions the scroll prefers travel, if it prefers
    /// any.
    pub preferred_travel: Option<(CssPixels, CssPixels)>,
}

#[derive(Clone, Copy, Default)]
pub struct SnapAxisChoice {
    pub offset: CssPixels,
    pub area: SnapAreaIdentity,
}

struct SnapAxisGeometry {
    snapport_start: CssPixels,
    snapport_size: CssPixels,
    min_offset: CssPixels,
    max_offset: CssPixels,
}

fn abs(value: CssPixels) -> CssPixels {
    if value < CssPixels::default() { -value } else { value }
}

fn x_axis_geometry(geometry: &SnapContainerGeometry) -> SnapAxisGeometry {
    SnapAxisGeometry {
        snapport_start: geometry.snapport.left(),
        snapport_size: geometry.snapport.width,
        min_offset: geometry.min_scroll_offset.x,
        max_offset: geometry.max_scroll_offset.x,
    }
}

fn y_axis_geometry(geometry: &SnapContainerGeometry) -> SnapAxisGeometry {
    SnapAxisGeometry {
        snapport_start: geometry.snapport.top(),
        snapport_size: geometry.snapport.height,
        min_offset: geometry.min_scroll_offset.y,
        max_offset: geometry.max_scroll_offset.y,
    }
}

fn snap_position_candidate_for_axis(
    alignment: SnapAlign,
    area_start: CssPixels,
    area_size: CssPixels,
    geometry: &SnapAxisGeometry,
) -> Option<SnapPositionCandidate> {
    let offset = match alignment {
        SnapAlign::None => return None,
        SnapAlign::Start => area_start - geometry.snapport_start,
        SnapAlign::End => area_start + area_size - (geometry.snapport_start + geometry.snapport_size),
        SnapAlign::Center => area_start + area_size / 2 - (geometry.snapport_start + geometry.snapport_size / 2),
    };

    // https://drafts.csswg.org/css-scroll-snap-1/#unreachable
    // If a snap position is unreachable as specified, such that aligning to it would require scrolling the scroll
    // container's viewport past the edge of its scrollable overflow area, the used snap position for this snap area is
    // the position resulting from scrolling as much as possible in each relevant axis toward the desired snap position.
    let candidate = SnapPositionCandidate {
        offset: offset.clamp(geometry.min_offset, geometry.max_offset),
        align: alignment,
        area_offset_start: area_start - geometry.snapport_start,
        area_offset_end: area_start + area_size - geometry.snapport_start,
        snapport_size: geometry.snapport_size,
        min_offset: geometry.min_offset,
        max_offset: geometry.max_offset,
        ..Default::default()
    };
    Some(candidate)
}

fn is_beyond_in_direction(offset: CssPixels, boundary: CssPixels, direction: CssPixels) -> bool {
    // AD-HOC: Offsets within one pixel of the offset a scroll travels from count as being at it, so that a fractional
    //         scroll offset cannot re-select the snap position the scroll started from. This matches other engines.
    #[allow(non_snake_case)]
    let SNAP_POSITION_BOUNDARY_TOLERANCE: CssPixels = CssPixels::from_integer(1);
    if direction > CssPixels::default() {
        offset >= boundary + SNAP_POSITION_BOUNDARY_TOLERANCE
    } else {
        offset <= boundary - SNAP_POSITION_BOUNDARY_TOLERANCE
    }
}

fn is_at_or_beyond_in_direction(offset: CssPixels, boundary: CssPixels, direction: CssPixels) -> bool {
    if direction > CssPixels::default() {
        offset >= boundary
    } else {
        offset <= boundary
    }
}

pub fn snap_area_is_visible_at_cross_axis_offset(
    candidate: &SnapPositionCandidate,
    cross_axis_offset: CssPixels,
) -> bool {
    cross_axis_offset > candidate.cross_axis_visible_range_start
        && cross_axis_offset < candidate.cross_axis_visible_range_end
}

/// Whether the snapport at `offset` is aligned with `candidate`'s snap area, or lies within it where the area covers
/// the snapport.
pub fn candidate_has_snap_position_at(candidate: &SnapPositionCandidate, offset: CssPixels) -> bool {
    if candidate.offset == offset {
        return true;
    }
    if !candidate_covers_snapport(candidate) {
        return false;
    }
    let start = candidate
        .area_offset_start
        .clamp(candidate.min_offset, candidate.max_offset);
    let end = (candidate.area_offset_end - candidate.snapport_size).clamp(candidate.min_offset, candidate.max_offset);
    offset >= start && offset <= end
}

/// Whether `offset` is still a snap position that `candidate`'s snap area offers among the other snap areas in
/// `candidates`, dodging those inside it where it covers the snapport.
pub fn candidate_offers_snap_position_at(
    candidate: &SnapPositionCandidate,
    candidates: &[SnapPositionCandidate],
    offset: CssPixels,
    cross_axis_offset: CssPixels,
) -> bool {
    if candidate.offset == offset {
        return true;
    }
    // NB: Each range of offsets that selection dodges toward lies in a gap between the other snap areas inside the
    //     covering one, so the offset is still offered if one of those gaps offers it, wherever the destination was.
    gaps_between_other_areas(candidate, candidates, candidate.snapport_size, Some(cross_axis_offset))
        .into_iter()
        .filter_map(|gap| offsets_within_gap(candidate, gap, candidate.snapport_size))
        .any(|range| offset >= range.start && offset <= range.end)
}

fn other_area_is_obstacle(
    other: &SnapPositionCandidate,
    area: (CssPixels, CssPixels),
    cross_axis_offset: Option<CssPixels>,
) -> bool {
    let intruder = (other.area_offset_start, other.area_offset_end);
    if intruder.0 > area.1 || intruder.1 < area.0 || (intruder.0 <= area.0 && intruder.1 >= area.1) {
        return false;
    }
    // NB: An area the snapport cannot reach on the cross axis never lies inside it, so it is no obstacle.
    cross_axis_offset.is_none_or(|offset| snap_area_is_visible_at_cross_axis_offset(other, offset))
}

/// The stretches of `candidate`'s covering snap area that none of the other snap areas in `candidates` reach into.
fn gaps_between_other_areas(
    candidate: &SnapPositionCandidate,
    candidates: &[SnapPositionCandidate],
    snapport_size: CssPixels,
    cross_axis_offset: Option<CssPixels>,
) -> Vec<(CssPixels, CssPixels)> {
    let area = (candidate.area_offset_start, candidate.area_offset_end);
    if area.1 - area.0 <= snapport_size {
        return Vec::new();
    }
    let mut obstacles: Vec<_> = candidates
        .iter()
        .filter(|other| other_area_is_obstacle(other, area, cross_axis_offset))
        .map(|other| (other.area_offset_start, other.area_offset_end))
        .collect();
    obstacles.sort_by_key(|obstacle| obstacle.0);
    let mut gaps = Vec::new();
    let mut gap_start = area.0;
    for obstacle in obstacles {
        if obstacle.0 > gap_start {
            gaps.push((gap_start, obstacle.0));
        }
        gap_start = gap_start.max(obstacle.1);
    }
    if area.1 > gap_start {
        gaps.push((gap_start, area.1));
    }
    gaps
}

/// The scroll offsets at which the snapport lies within `gap` of `candidate`'s covering snap area, or where it aligns
/// to the edges of the gap as the area's alignment says if the gap is no larger than the snapport.
fn offsets_within_gap(
    candidate: &SnapPositionCandidate,
    gap: (CssPixels, CssPixels),
    snapport_size: CssPixels,
) -> Option<CoveringRange> {
    if gap.0 >= gap.1 {
        return None;
    }
    let (min, max) = (gap.0, gap.1 - snapport_size);
    let (start, end) = if max > min {
        (min, max)
    } else {
        let offset = match candidate.align {
            SnapAlign::End => max,
            SnapAlign::Center => (min + max) / 2,
            _ => min,
        };
        let offset = offset.clamp(candidate.area_offset_start, candidate.area_offset_end - snapport_size);
        (offset, offset)
    };
    Some(CoveringRange {
        start: start.clamp(candidate.min_offset, candidate.max_offset),
        end: end.clamp(candidate.min_offset, candidate.max_offset),
    })
}

/// Whether `candidate`'s snap area is larger than the snapport, so that it offers the scroll offsets at which it covers
/// the snapport as snap positions.
pub fn candidate_covers_snapport(candidate: &SnapPositionCandidate) -> bool {
    candidate.area_offset_end - candidate.area_offset_start > candidate.snapport_size
}

fn chosen_offset_is_visible_at_cross_axis_offset(
    candidates: &[SnapPositionCandidate],
    offset: CssPixels,
    cross_axis_offset: CssPixels,
) -> bool {
    candidates.iter().any(|candidate| {
        snap_area_is_visible_at_cross_axis_offset(candidate, cross_axis_offset)
            && candidate_has_snap_position_at(candidate, offset)
    })
}

pub fn snap_destination_for(
    unsnapped_destination: CssPixelPoint,
    x_offset: Option<CssPixels>,
    y_offset: Option<CssPixels>,
    evaluated_axes: SnapAxes,
) -> SnapDestination {
    SnapDestination {
        position: CssPixelPoint {
            x: x_offset.unwrap_or(unsnapped_destination.x),
            y: y_offset.unwrap_or(unsnapped_destination.y),
        },
        snapped_x: x_offset.is_some(),
        snapped_y: y_offset.is_some(),
        evaluated_x: evaluated_axes.x,
        evaluated_y: evaluated_axes.y,
        snapped_areas: Default::default(),
    }
}

pub fn chosen_offsets_are_mutually_visible(
    candidates: &SnapAxisCandidates,
    x_offset: CssPixels,
    y_offset: CssPixels,
) -> bool {
    chosen_offset_is_visible_at_cross_axis_offset(&candidates.x_candidates, x_offset, y_offset)
        && chosen_offset_is_visible_at_cross_axis_offset(&candidates.y_candidates, y_offset, x_offset)
}

// https://drafts.csswg.org/css-scroll-snap-1/#snap-overflow
// If the snap area is larger than the snapport in a particular axis, then any scroll position in which the snap area
// covers the snapport, and the distance between the geometrically previous and subsequent snap positions in that axis
// is larger than size of the snapport in that axis, is a valid snap position in that axis.
// INTEROP: Other engines treat the other snap areas inside a covering snap area as obstacles: the scroll offsets they
//          offer keep the snapport clear of them, nearest the destination. Where no such offset fits between them,
//          the snapport aligns to the edge of an obstacle as the covering snap area's alignment says.
/// The scroll offsets at which `candidate`'s snap area covers the snapport and dodges the other snap areas in
/// `candidates`, as near to `destination` as they can be, or none if the area isn't larger than the snapport.
fn covering_offsets_dodging_other_areas(
    candidate: &SnapPositionCandidate,
    candidates: &[SnapPositionCandidate],
    destination: CssPixels,
    snapport_size: CssPixels,
    cross_axis_offset: Option<CssPixels>,
    restrict: impl Fn(CoveringRange) -> Option<CoveringRange>,
) -> Option<CoveringRange> {
    let area = (candidate.area_offset_start, candidate.area_offset_end);
    if area.1 - area.0 <= snapport_size {
        return None;
    }
    let preferred = (destination, destination + snapport_size);
    let mut backward = area;
    let mut middle = Some(area);
    let mut forward = area;
    for other in candidates {
        if !other_area_is_obstacle(other, area, cross_axis_offset) {
            continue;
        }
        let intruder = (other.area_offset_start, other.area_offset_end);
        // NB: The offsets ahead of every obstacle that reaches into the preferred snapport.
        if intruder.1 < preferred.0 {
            backward.0 = backward.0.max(intruder.1);
        } else {
            backward.1 = backward.1.min(intruder.0);
        }
        // NB: The offsets past every obstacle that reaches into the preferred snapport.
        if intruder.0 > preferred.1 {
            forward.1 = forward.1.min(intruder.0);
        } else {
            forward.0 = forward.0.max(intruder.1);
        }
        // NB: The offsets between the obstacles on either side of the preferred snapport.
        if let Some(range) = middle.as_mut() {
            let intruder_contains_snapport = intruder.0 <= preferred.0 && intruder.1 >= preferred.1;
            let snapport_contains_intruder = preferred.0 <= intruder.0 && preferred.1 >= intruder.1;
            if intruder_contains_snapport || snapport_contains_intruder {
                middle = None;
            } else if intruder.0 <= preferred.0 {
                range.0 = range.0.max(intruder.1);
            } else {
                range.1 = range.1.min(intruder.0);
            }
        }
    }
    let offsets_within =
        |gap: (CssPixels, CssPixels)| offsets_within_gap(candidate, gap, snapport_size).and_then(&restrict);
    if let Some(range) = middle.and_then(offsets_within) {
        return Some(range);
    }
    let distance = |range: &CoveringRange| abs(destination.clamp(range.start, range.end) - destination);
    match (offsets_within(backward), offsets_within(forward)) {
        (Some(backward), Some(forward)) => Some(if distance(&backward) < distance(&forward) {
            backward
        } else {
            forward
        }),
        (backward, forward) => backward.or(forward),
    }
}

pub fn choose_snap_offset_for_axis(
    candidates: &[SnapPositionCandidate],
    selection: &SnapAxisSelection,
    snapport_size: CssPixels,
    strictness: SnapStrictness,
    cross_axis_offset: Option<CssPixels>,
    snapport_cross_axis_offset: CssPixels,
    only_area: Option<SnapAreaIdentity>,
) -> Option<SnapAxisChoice> {
    // AD-HOC: The parameters under which a proximity snap container snaps are left to the user agent. Match the
    //         threshold used by other engines, one third of the snapport size in the snapping axis.
    let proximity_range = snapport_size / 3;
    #[allow(non_snake_case)]
    let SNAP_POSITION_BOUNDARY_TOLERANCE: CssPixels = CssPixels::from_integer(1);
    // AD-HOC: A scroll by a page prefers the snap positions it reaches traveling no more than a page, so that it does
    //         not skip past content it never showed, and at least part of one, so that it moves on. It falls back to
    //         the others only when none of those is valid. This matches other engines.
    let preferred_offsets = selection
        .preferred_travel
        .filter(|_| selection.direction != CssPixels::default())
        .map(|(least, most)| {
            if selection.direction > CssPixels::default() {
                (selection.start + least, selection.start + most)
            } else {
                (selection.start - most, selection.start - least)
            }
        });
    let mut best_choice = None;
    let mut best_distance = CssPixels::default();
    let mut best_preferred_choice = None;
    let mut best_preferred_distance = CssPixels::default();
    let mut consider_candidate = |offset: CssPixels, candidate: &SnapPositionCandidate, is_preferred: bool| {
        let distance = abs(offset - selection.destination);
        if strictness == SnapStrictness::Proximity && distance > proximity_range {
            return;
        }
        let (choice, choice_distance) = if is_preferred {
            (&mut best_preferred_choice, &mut best_preferred_distance)
        } else {
            (&mut best_choice, &mut best_distance)
        };
        if choice.is_none() || distance < *choice_distance {
            *choice = Some(SnapAxisChoice {
                offset,
                area: candidate.area,
            });
            *choice_distance = distance;
        }
    };
    let is_preferred_offset =
        |offset: CssPixels| preferred_offsets.is_some_and(|(start, end)| offset >= start && offset <= end);
    let mut first_always_stop_choice: Option<SnapAxisChoice> = None;
    let mut track_always_stop_candidate = |candidate: &SnapPositionCandidate| {
        if first_always_stop_choice
            .as_ref()
            .is_none_or(|choice| abs(candidate.offset - selection.start) < abs(choice.offset - selection.start))
        {
            first_always_stop_choice = Some(SnapAxisChoice {
                offset: candidate.offset,
                area: candidate.area,
            });
        }
    };
    for candidate in candidates {
        if only_area.as_ref().is_some_and(|area| candidate.area != *area) {
            continue;
        }

        // https://drafts.csswg.org/css-scroll-snap-1/#snap-scope
        // Since the purpose of scroll snapping is to align content within the scrollport for optimal viewing, a
        // scroll position cannot be considered a valid snap position if snapping to it would leave the contributing
        // snap area entirely outside the snapport, even if it otherwise satisfies the required alignment of the snap
        // area.
        if cross_axis_offset.is_some_and(|offset| !snap_area_is_visible_at_cross_axis_offset(candidate, offset)) {
            continue;
        }
        if selection.direction != CssPixels::default()
            && candidate.always_stop
            && is_beyond_in_direction(candidate.offset, selection.start, selection.direction)
        {
            track_always_stop_candidate(candidate);
        }
        if selection.starting_positions_boundary.is_none_or(|boundary| {
            is_beyond_in_direction(candidate.offset, selection.start, selection.direction)
                && is_at_or_beyond_in_direction(candidate.offset, boundary, selection.direction)
        }) {
            consider_candidate(candidate.offset, candidate, false);
            if is_preferred_offset(candidate.offset) {
                consider_candidate(candidate.offset, candidate, true);
            }
        }

        // NB: A snap area larger than the snapport contributes the scroll offsets at which it covers the snapport,
        //     dodging the other snap areas inside it, and of those the offset nearest the destination. A relative
        //     scroll may not select the part of the offsets it has already traveled past, which is the part at or
        //     behind the offset it started from, so that part is left out of each range before the nearest is chosen.
        //     The part short of the starting positions boundary stays, so that a scroll stops at the end of an area
        //     it would otherwise overshoot.
        let ahead_of_start = |range: CoveringRange| {
            let mut range = range;
            if selection.starting_positions_boundary.is_some() {
                if selection.direction > CssPixels::default() {
                    range.start = range.start.max(selection.start + SNAP_POSITION_BOUNDARY_TOLERANCE);
                } else if selection.direction < CssPixels::default() {
                    range.end = range.end.min(selection.start - SNAP_POSITION_BOUNDARY_TOLERANCE);
                }
            }
            (range.start <= range.end).then_some(range)
        };
        if let Some(covering_range) = covering_offsets_dodging_other_areas(
            candidate,
            candidates,
            selection.destination,
            snapport_size,
            Some(snapport_cross_axis_offset),
            ahead_of_start,
        ) {
            consider_candidate(
                selection.destination.clamp(covering_range.start, covering_range.end),
                candidate,
                false,
            );
            if let Some((start, end)) = preferred_offsets {
                let start = start.max(covering_range.start);
                let end = end.min(covering_range.end);
                if start <= end {
                    consider_candidate(selection.destination.clamp(start, end), candidate, true);
                }
            }
        }
    }
    if best_preferred_choice.is_some() {
        best_choice = best_preferred_choice;
    }

    // https://drafts.csswg.org/css-scroll-snap-1/#valdef-scroll-snap-type-mandatory
    // If a valid snap position exists then the scroll container must snap at the termination of a scroll (if none
    // exist then no snapping occurs).
    // NB: A mandatory container whose scroll has no snap position ahead of it in the direction of travel therefore
    //     falls back to the snap position nearest the destination.
    if best_choice.is_none()
        && selection.starting_positions_boundary.is_some()
        && strictness == SnapStrictness::Mandatory
    {
        let fallback_selection = SnapAxisSelection {
            destination: selection.destination,
            start: selection.destination,
            direction: CssPixels::default(),
            starting_positions_boundary: None,
            preferred_travel: None,
        };
        best_choice = choose_snap_offset_for_axis(
            candidates,
            &fallback_selection,
            snapport_size,
            strictness,
            cross_axis_offset,
            snapport_cross_axis_offset,
            only_area,
        );
    }

    // https://drafts.csswg.org/css-scroll-snap-1/#scroll-snap-stop
    // always
    //     The scroll container must not pass over a snap position defined by this element during the execution of a
    //     scrolling operation; it must instead snap to the first of this element's snap positions.
    if let (Some(best), Some(first)) = (best_choice.as_ref(), first_always_stop_choice.as_ref()) {
        let always_stop_position_is_passed_over = if selection.direction > CssPixels::default() {
            best.offset > first.offset
        } else {
            best.offset < first.offset
        };
        if always_stop_position_is_passed_over {
            best_choice = first_always_stop_choice;
        }
    }
    best_choice
}

/// The axes a scroll selects a snap position in: those the container snaps in that the scroll traveled in, or every
/// axis the container snaps in when the scroll traveled in none.
pub fn axes_to_evaluate(container_axes: SnapAxes, strategy: &SnapSelectionStrategy) -> SnapAxes {
    // NB: A scroll selects a snap position only in the axes it traveled in, so that the offset of an axis its input
    //     never moved is left where it is. A scroll that traveled in no axis, such as one with only an intended end
    //     position, selects a snap position in every axis the container snaps in.
    let snaps_in_axis = |container_snaps_in_axis: bool, axis_displacement: CssPixels| {
        container_snaps_in_axis && (strategy.displacement.is_zero() || axis_displacement != CssPixels::default())
    };
    SnapAxes {
        x: snaps_in_axis(container_axes.x, strategy.displacement.x),
        y: snaps_in_axis(container_axes.y, strategy.displacement.y),
    }
}

pub fn build_snap_candidates(
    geometry: &SnapContainerGeometry,
    areas: &[SnapAreaGeometry],
    collect_axes: SnapAxes,
) -> SnapAxisCandidates {
    let x_geometry = x_axis_geometry(geometry);
    let y_geometry = y_axis_geometry(geometry);
    let mut candidates = SnapAxisCandidates::default();
    for area in areas {
        let area_rect = &area.rect;
        if collect_axes.x
            && let Some(mut candidate) =
                snap_position_candidate_for_axis(area.align_x, area_rect.left(), area_rect.width, &x_geometry)
        {
            candidate.area = area.identity;
            candidate.always_stop = area.always_stop;
            candidate.cross_axis_visible_range_start =
                area_rect.top() - y_geometry.snapport_start - y_geometry.snapport_size;
            candidate.cross_axis_visible_range_end = area_rect.bottom() - y_geometry.snapport_start;
            candidates.x_candidates.push(candidate);
        }
        if collect_axes.y
            && let Some(mut candidate) =
                snap_position_candidate_for_axis(area.align_y, area_rect.top(), area_rect.height, &y_geometry)
        {
            candidate.area = area.identity;
            candidate.always_stop = area.always_stop;
            candidate.cross_axis_visible_range_start =
                area_rect.left() - x_geometry.snapport_start - x_geometry.snapport_size;
            candidate.cross_axis_visible_range_end = area_rect.right() - x_geometry.snapport_start;
            candidates.y_candidates.push(candidate);
        }
    }
    candidates
}

pub fn snap_areas_at_offset(
    candidates: &[SnapPositionCandidate],
    offset: CssPixels,
    cross_axis_offset: CssPixels,
) -> Vec<SnapAreaIdentity> {
    candidates
        .iter()
        .filter(|candidate| {
            snap_area_is_visible_at_cross_axis_offset(candidate, cross_axis_offset)
                && candidate_has_snap_position_at(candidate, offset)
                && candidate.area.is_valid()
        })
        .map(|candidate| candidate.area)
        .collect()
}

/// https://drafts.csswg.org/css-scroll-snap-1/#choosing
pub fn select_snap_destination_with_candidates(
    geometry: &SnapContainerGeometry,
    candidates: &SnapAxisCandidates,
    destination: CssPixelPoint,
    strategy: &SnapSelectionStrategy,
    evaluated_axes: SnapAxes,
) -> SnapDestination {
    let snaps_x = evaluated_axes.x;
    let snaps_y = evaluated_axes.y;
    if !snaps_x && !snaps_y {
        return SnapDestination {
            position: destination,
            ..Default::default()
        };
    }
    let snapport = &geometry.snapport;
    let strictness = geometry.strictness;
    let axis_selection = |axis_destination: CssPixels,
                          axis_displacement: CssPixels,
                          axis_start: Option<CssPixels>,
                          axis_boundary: Option<CssPixels>,
                          snapport_length: CssPixels| {
        let Some(axis_start) = axis_start.filter(|_| axis_displacement != CssPixels::default()) else {
            return SnapAxisSelection {
                destination: axis_destination,
                start: axis_destination,
                direction: CssPixels::default(),
                starting_positions_boundary: None,
                preferred_travel: None,
            };
        };
        let mut boundary = None;
        if strategy.r#type != SnapSelectionStrategyType::EndPosition {
            boundary = Some(axis_boundary.unwrap_or(axis_start));
        }
        SnapAxisSelection {
            destination: axis_destination,
            start: axis_start,
            direction: axis_displacement,
            starting_positions_boundary: boundary,
            preferred_travel: strategy
                .is_page_scroll
                .then(|| (snapport_length.scaled(0.4), snapport_length)),
        }
    };
    let axis_of = |offset: Option<CssPixelPoint>, horizontal: bool| {
        offset.map(|offset| if horizontal { offset.x } else { offset.y })
    };
    let x_selection = axis_selection(
        destination.x,
        strategy.displacement.x,
        axis_of(strategy.start_offset, true),
        axis_of(strategy.starting_positions_boundary, true),
        snapport.width,
    );
    let y_selection = axis_selection(
        destination.y,
        strategy.displacement.y,
        axis_of(strategy.start_offset, false),
        axis_of(strategy.starting_positions_boundary, false),
        snapport.height,
    );
    let choose_x = |cross_axis_offset: Option<CssPixels>, only_area: Option<SnapAreaIdentity>| {
        choose_snap_offset_for_axis(
            &candidates.x_candidates,
            &x_selection,
            snapport.width,
            strictness,
            cross_axis_offset,
            cross_axis_offset.unwrap_or(destination.y),
            only_area,
        )
    };
    let choose_y = |cross_axis_offset: Option<CssPixels>, only_area: Option<SnapAreaIdentity>| {
        choose_snap_offset_for_axis(
            &candidates.y_candidates,
            &y_selection,
            snapport.height,
            strictness,
            cross_axis_offset,
            cross_axis_offset.unwrap_or(destination.x),
            only_area,
        )
    };
    let mut x_choice = None;
    let mut y_choice = None;
    if snaps_x && snaps_y {
        x_choice = choose_x(None, None);
        y_choice = choose_y(None, None);
        if let (Some(x), Some(y)) = (x_choice.as_ref(), y_choice.as_ref())
            && !chosen_offsets_are_mutually_visible(candidates, x.offset, y.offset)
        {
            // AD-HOC: A snap area is visible at its own snap positions, so one axis keeps the position it chose while
            //         the other gives up its own and takes the one the same area offers. Of the two areas, the one
            //         leaving the scroll container nearest its destination is followed. This matches other engines.
            let mut y_of_x_area = None;
            let mut x_of_y_area = None;
            if x.area.is_valid() {
                y_of_x_area = choose_y(Some(x.offset), Some(x.area));
            }
            if y.area.is_valid() {
                x_of_y_area = choose_x(Some(y.offset), Some(y.area));
            }
            let distance_to_destination = |x_axis_choice: &SnapAxisChoice, y_axis_choice: &SnapAxisChoice| {
                math::hypot(
                    (x_axis_choice.offset - x_selection.destination).to_double(),
                    (y_axis_choice.offset - y_selection.destination).to_double(),
                )
            };
            let mut follows_x_area = y_of_x_area.is_some();
            if let (Some(y_of_x), Some(x_of_y)) = (y_of_x_area.as_ref(), x_of_y_area.as_ref()) {
                follows_x_area = distance_to_destination(x, y_of_x) < distance_to_destination(x_of_y, y);
            }
            if follows_x_area {
                y_choice = y_of_x_area;
            } else if x_of_y_area.is_some() {
                x_choice = x_of_y_area;
            } else {
                // NB: Neither area offers a snap position in both axes, so the axis whose chosen offset is farther
                //     from its destination is chosen again from the positions visible at the other axis's offset.
                if abs(x.offset - x_selection.destination) <= abs(y.offset - y_selection.destination) {
                    y_choice = choose_y(Some(x.offset), None);
                } else {
                    x_choice = choose_x(Some(y.offset), None);
                }
            }
        }
        // NB: Each axis chose among the offsets at which an area covering the snapport dodges the areas inside it at the
        //     other axis's destination, so a covering choice is checked again at the offset the other axis chose.
        let offered_at = |axis_candidates: &[SnapPositionCandidate], choice: &SnapAxisChoice, cross: CssPixels| {
            axis_candidates.iter().any(|candidate| {
                candidate.area == choice.area
                    && candidate_offers_snap_position_at(candidate, axis_candidates, choice.offset, cross)
            })
        };
        // NB: The pair chosen so far keeps both contributing areas visible, so a replacement that would not keep it
        //     is dropped.
        if let (Some(x), Some(y)) = (x_choice, y_choice) {
            if !offered_at(&candidates.x_candidates, &x, y.offset) {
                x_choice = choose_x(Some(y.offset), None);
            } else if !offered_at(&candidates.y_candidates, &y, x.offset) {
                y_choice = choose_y(Some(x.offset), None);
            }
            if let (Some(new_x), Some(new_y)) = (x_choice.as_ref(), y_choice.as_ref())
                && !chosen_offsets_are_mutually_visible(candidates, new_x.offset, new_y.offset)
            {
                x_choice = Some(x);
                y_choice = Some(y);
            }
        }
        if x_choice.is_some() && y_choice.is_none() {
            x_choice = choose_x(Some(destination.y), None);
        } else if y_choice.is_some() && x_choice.is_none() {
            y_choice = choose_y(Some(destination.x), None);
        }
    } else if snaps_x {
        x_choice = choose_x(Some(destination.y), None);
    } else if snaps_y {
        y_choice = choose_y(Some(destination.x), None);
    }
    let x_offset = x_choice.map(|choice| choice.offset);
    let y_offset = y_choice.map(|choice| choice.offset);
    let mut snap_destination =
        snap_destination_for(destination, x_offset, y_offset, SnapAxes { x: snaps_x, y: snaps_y });
    if let Some(x_offset) = x_offset {
        snap_destination.snapped_areas.x =
            snap_areas_at_offset(&candidates.x_candidates, x_offset, snap_destination.position.y);
    }
    if let Some(y_offset) = y_offset {
        snap_destination.snapped_areas.y =
            snap_areas_at_offset(&candidates.y_candidates, y_offset, snap_destination.position.x);
    }
    snap_destination
}

/// https://drafts.csswg.org/css-scroll-snap-1/#choosing
pub fn select_snap_destination(
    geometry: &SnapContainerGeometry,
    areas: &[SnapAreaGeometry],
    destination: CssPixelPoint,
    strategy: &SnapSelectionStrategy,
) -> SnapDestination {
    let evaluated_axes = axes_to_evaluate(geometry.axes, strategy);
    if evaluated_axes.is_empty() {
        return SnapDestination {
            position: destination,
            ..Default::default()
        };
    }
    let candidates = build_snap_candidates(geometry, areas, evaluated_axes);
    select_snap_destination_with_candidates(geometry, &candidates, destination, strategy, evaluated_axes)
}

// The largest share of a momentum delta that the delta after it may keep for the momentum to be considered decaying.
const MAXIMUM_MOMENTUM_DECAY_SHARE: f64 = 0.96;

// The share a momentum delta keeps of the one before it is treated as no larger than this, so that momentum which
// barely decays is predicted to travel a hundred times the distance of its latest delta rather than forever.
const MAXIMUM_SLOW_MOMENTUM_DECAY_SHARE: f64 = 0.99;

// The number of consecutively smaller momentum deltas after which momentum that decays only slowly is predicted from
// anyway.
const DECAYING_DELTAS_BEFORE_SLOW_DECAY_IS_PREDICTED_FROM: u32 = 3;

/// The displacement the momentum of a flick has left to travel, estimated from the deltas that momentum has produced
/// so far.
#[derive(Default)]
pub struct MomentumFlingEstimator {
    previous_momentum_delta: Option<CssPixelPoint>,
    consecutively_decaying_momentum_deltas: u32,
}

impl MomentumFlingEstimator {
    pub fn reset(&mut self) {
        self.previous_momentum_delta = None;
        self.consecutively_decaying_momentum_deltas = 0;
    }

    /// The displacement left to travel, including the delta given; momentum that has not yet decayed far enough to
    /// tell where it is headed reports no estimate.
    pub fn estimate_remaining_displacement(&mut self, momentum_delta: CssPixelPoint) -> Option<CssPixelPoint> {
        // A step without movement says nothing about how the momentum decays.
        if momentum_delta.is_zero() {
            return None;
        }
        let previous_momentum_delta = self.previous_momentum_delta;
        self.previous_momentum_delta = Some(momentum_delta);

        // The share the delta keeps of the one before it is what the momentum decays by, so the first delta of a flick
        // says nothing about where it is headed.
        let previous_momentum_delta = previous_momentum_delta?;
        let distance = math::hypot(momentum_delta.x.to_double(), momentum_delta.y.to_double());
        let previous_distance = math::hypot(
            previous_momentum_delta.x.to_double(),
            previous_momentum_delta.y.to_double(),
        );
        if previous_distance <= 0.0 {
            return None;
        }
        let decay_share = distance / previous_distance;
        if decay_share < 1.0 {
            self.consecutively_decaying_momentum_deltas = self.consecutively_decaying_momentum_deltas.wrapping_add(1);
        } else {
            self.consecutively_decaying_momentum_deltas = 0;
        }
        let momentum_is_decaying = decay_share < MAXIMUM_MOMENTUM_DECAY_SHARE
            || (self.consecutively_decaying_momentum_deltas >= DECAYING_DELTAS_BEFORE_SLOW_DECAY_IS_PREDICTED_FROM
                && decay_share < 1.0);
        if !momentum_is_decaying {
            return None;
        }

        // Each delta keeps the same share of the one before it, so the deltas still to come sum to the delta given
        // divided by the share it loses each time.
        let remaining_distance_factor = 1.0 / (1.0 - super::min(decay_share, MAXIMUM_SLOW_MOMENTUM_DECAY_SHARE));
        Some(CssPixelPoint {
            x: CssPixels::nearest_value_for(momentum_delta.x.to_double() * remaining_distance_factor),
            y: CssPixels::nearest_value_for(momentum_delta.y.to_double() * remaining_distance_factor),
        })
    }
}
