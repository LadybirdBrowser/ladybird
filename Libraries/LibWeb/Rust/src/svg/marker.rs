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
