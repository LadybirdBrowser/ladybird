/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::coverage::Coverage;
use crate::draw::{Rect, Transform};
use crate::geometry::{Edges, union};

/// A rect and the radii that `clamped_radii()` gives for it.
pub(crate) type ClampedRoundedRect = (Rect, Option<([f32; 4], [f32; 4])>);

/// The touched pixels include a pixel around them for antialiasing and are cut to `limit`. A corner behind the viewer gives all of `limit`.
pub(crate) fn device_bounds(rect: Rect, transform: &Transform, limit: Edges) -> Option<Edges> {
    bounds_with_margin(rect, transform, limit, 1)
}

pub(crate) fn pixel_bounds(rect: Rect, transform: &Transform, limit: Edges) -> Option<Edges> {
    bounds_with_margin(rect, transform, limit, 0)
}

fn bounds_with_margin(rect: Rect, transform: &Transform, limit: Edges, margin: i64) -> Option<Edges> {
    if rect.is_empty_or_invalid() {
        return None;
    }
    let m = transform.elements.map(|row| row.map(f64::from));
    let [left, top, right, bottom] = rect.edges().map(f64::from);
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let corners = [(left, top), (right, top), (right, bottom), (left, bottom)];
    let weights = corners.map(|(x, y)| m[3][0] * x + m[3][1] * y + m[3][3]);
    if !weights.iter().all(|w| w.is_finite()) || weights.iter().all(|&w| w <= 0.0) {
        return None;
    }
    if weights.iter().any(|&w| w <= 1e-9) {
        return Some(limit);
    }
    for ((x, y), w) in corners.into_iter().zip(weights) {
        let target_x = (m[0][0] * x + m[0][1] * y + m[0][3]) / w;
        let target_y = (m[1][0] * x + m[1][1] * y + m[1][3]) / w;
        bounds = [
            bounds[0].min(target_x),
            bounds[1].min(target_y),
            bounds[2].max(target_x),
            bounds[3].max(target_y),
        ];
    }
    if !bounds.iter().all(|value| value.is_finite()) {
        return None;
    }
    let clamp = |value: f64| value.clamp(limit[0].min(limit[1]) as f64 - 1e9, limit[2].max(limit[3]) as f64 + 1e9);
    let edges = [
        clamp(bounds[0]).floor() as i64 - margin,
        clamp(bounds[1]).floor() as i64 - margin,
        clamp(bounds[2]).ceil() as i64 + margin,
        clamp(bounds[3]).ceil() as i64 + margin,
    ];
    Some(edges)
}

pub(crate) fn coverage_bounds(coverage: &Coverage) -> Option<Edges> {
    let clip = coverage.clip();
    let origin = (i64::from(clip.x), i64::from(clip.y));
    coverage
        .quads()
        .map(|quad| {
            let (x, y) = (origin.0 + i64::from(quad.x), origin.1 + i64::from(quad.y));
            [x, y, x + i64::from(quad.width), y + i64::from(quad.height)]
        })
        .reduce(union)
}
