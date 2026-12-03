/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgfx_rust::FloatPoint;

#[derive(Clone, Copy)]
pub(crate) struct MarkerVertex {
    pub point: FloatPoint,
    pub direction: f64,
}

impl MarkerVertex {
    pub fn unoriented(point: FloatPoint) -> Self {
        Self { point, direction: 0.0 }
    }
}

pub(crate) fn line_direction(start: FloatPoint, end: FloatPoint) -> Option<f64> {
    let dx = f64::from(end.x) - f64::from(start.x);
    let dy = f64::from(end.y) - f64::from(start.y);
    (dx.is_finite() && dy.is_finite() && (dx != 0.0 || dy != 0.0)).then(|| ak::math::atan2(dy, dx))
}

#[derive(Clone, Copy)]
pub(crate) struct SegmentDirection {
    pub start: f64,
    pub end: f64,
}

impl SegmentDirection {
    pub fn uniform(direction: f64) -> Self {
        Self {
            start: direction,
            end: direction,
        }
    }
}

fn resolve_segment_directions(segment_directions: &[Option<SegmentDirection>]) -> Vec<SegmentDirection> {
    // https://svgwg.org/svg2-draft/paths.html#PathDirectionality
    // For a zero-length segment, the start direction is the "direction at the end of the closest preceding
    // non-zero length segment" when one exists. The end direction is the "direction at the start of the closest
    // following non-zero length segment" when one exists.
    // NB: Fill skipped zero-length segments before appending each nonzero segment.
    let mut resolved_directions = Vec::with_capacity(segment_directions.len());
    let mut previous_end = None;
    for (segment_index, &segment) in segment_directions.iter().enumerate() {
        let Some(segment) = segment else {
            continue;
        };
        let skipped_count = segment_index - resolved_directions.len();
        let gap_direction = SegmentDirection {
            start: previous_end.unwrap_or(segment.start),
            end: segment.start,
        };
        resolved_directions.extend(std::iter::repeat_n(gap_direction, skipped_count));
        resolved_directions.push(segment);
        previous_end = Some(segment.end);
    }

    let trailing_count = segment_directions.len() - resolved_directions.len();
    // If length of the entire path the segment belongs to is zero, then the direction at the
    // start of the segment points in the same direction as the positive x-axis.
    let trailing_direction = SegmentDirection::uniform(previous_end.unwrap_or(0.0));
    resolved_directions.extend(std::iter::repeat_n(trailing_direction, trailing_count));
    resolved_directions
}

/// Orient the markers and return the subpath's start and end tangents.
pub(crate) fn orient_subpath(
    vertices: &mut [MarkerVertex],
    segment_directions: &[Option<SegmentDirection>],
    closed: bool,
) -> SegmentDirection {
    assert_eq!(vertices.len(), segment_directions.len() + 1);

    let resolved_directions = resolve_segment_directions(segment_directions);
    let first_direction = resolved_directions.first().map_or(0.0, |segment| segment.start);
    let last_direction = resolved_directions.last().map_or(0.0, |segment| segment.end);
    vertices[0].direction = first_direction;

    // https://svgwg.org/svg2-draft/painting.html#RenderingMarkers
    // If the vertex is the start or end of an open subpath, then the marker is oriented in the path direction.
    // Otherwise, the marker is oriented in a direction half way between the direction at the end of the preceding
    // segment and the direction at the start of the following segment.
    for (vertex_index, vertex) in vertices.iter_mut().enumerate().skip(1) {
        let incoming = resolved_directions[vertex_index - 1].end;
        let outgoing = resolved_directions
            .get(vertex_index)
            .map_or(last_direction, |segment| segment.start);
        vertex.direction = bisecting_direction(incoming, outgoing);
    }

    if closed {
        let closing_direction = bisecting_direction(last_direction, first_direction);
        vertices[0].direction = closing_direction;
        vertices.last_mut().unwrap().direction = closing_direction;
    }

    SegmentDirection {
        start: first_direction,
        end: last_direction,
    }
}

pub(super) fn bisecting_direction(incoming: f64, outgoing: f64) -> f64 {
    use std::f64::consts::{PI, TAU};

    // AD-HOC: For opposite tangents, take the counterclockwise bisector from the incoming direction.
    // This matches Gecko and Blink.
    let turn = (outgoing - incoming).rem_euclid(TAU);
    let turn = if turn < PI { turn } else { turn - TAU };
    incoming + turn / 2.0
}
