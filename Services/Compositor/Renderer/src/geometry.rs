/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::draw::IntRect;
use crate::path::AffineTransform;

/// Edges of a rect of pixels as (left, top, right, bottom). Wide, so that outsets do not overflow.
pub(crate) type Edges = [i64; 4];

pub(crate) fn edges_of(rect: IntRect) -> Edges {
    let (x, y) = (i64::from(rect.x), i64::from(rect.y));
    [x, y, x + i64::from(rect.width), y + i64::from(rect.height)]
}

#[inline]
pub(crate) fn intersect(a: Edges, b: Edges) -> Option<Edges> {
    let edges = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (edges[0] < edges[2] && edges[1] < edges[3]).then_some(edges)
}

#[inline]
pub(crate) fn union(a: Edges, b: Edges) -> Edges {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

#[inline]
pub(crate) fn outset(edges: Edges, x: i64, y: i64) -> Edges {
    [edges[0] - x, edges[1] - y, edges[2] + x, edges[3] + y]
}

#[inline]
pub(crate) fn to_int_rect([left, top, right, bottom]: Edges) -> Option<IntRect> {
    let left = i32::try_from(left).ok()?;
    let top = i32::try_from(top).ok()?;
    let right = i32::try_from(right).ok()?;
    let bottom = i32::try_from(bottom).ok()?;
    Some(IntRect::new(
        left,
        top,
        right.checked_sub(left)?,
        bottom.checked_sub(top)?,
    ))
}

/// A 3x3 matrix, row by row, that maps a column vector.
pub(crate) type Matrix3 = [[f64; 3]; 3];

#[inline]
pub(crate) fn apply(m: &Matrix3, v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|row| m[row][0] * v[0] + m[row][1] * v[1] + m[row][2] * v[2])
}

#[inline]
pub(crate) fn multiply(a: &Matrix3, b: &Matrix3) -> Matrix3 {
    std::array::from_fn(|row| std::array::from_fn(|column| (0..3).map(|i| a[row][i] * b[i][column]).sum()))
}

/// The inverse: the transposed cofactors over the determinant. None where a value of it is not finite.
#[inline]
pub(crate) const fn invert(m: &Matrix3) -> Option<Matrix3> {
    let c = [
        [
            m[1][1] * m[2][2] - m[1][2] * m[2][1],
            m[1][2] * m[2][0] - m[1][0] * m[2][2],
            m[1][0] * m[2][1] - m[1][1] * m[2][0],
        ],
        [
            m[2][1] * m[0][2] - m[2][2] * m[0][1],
            m[2][2] * m[0][0] - m[2][0] * m[0][2],
            m[2][0] * m[0][1] - m[2][1] * m[0][0],
        ],
        [
            m[0][1] * m[1][2] - m[0][2] * m[1][1],
            m[0][2] * m[1][0] - m[0][0] * m[1][2],
            m[0][0] * m[1][1] - m[0][1] * m[1][0],
        ],
    ];
    let d = m[0][0] * c[0][0] + m[0][1] * c[0][1] + m[0][2] * c[0][2];
    if d == 0.0 || !d.is_finite() {
        return None;
    }
    let inverse = [
        [c[0][0] / d, c[1][0] / d, c[2][0] / d],
        [c[0][1] / d, c[1][1] / d, c[2][1] / d],
        [c[0][2] / d, c[1][2] / d, c[2][2] / d],
    ];
    let mut index = 0;
    while index < 9 {
        if !inverse[index / 3][index % 3].is_finite() {
            return None;
        }
        index += 1;
    }
    Some(inverse)
}

#[inline]
pub(crate) fn invert_affine(transform: &AffineTransform) -> Option<[[f64; 3]; 2]> {
    let t = transform;
    let [a, b, c, d, e, f] = [t.a, t.b, t.c, t.d, t.e, t.f].map(f64::from);
    let determinant = a * d - b * c;
    if determinant == 0.0 || !determinant.is_finite() {
        return None;
    }
    let inverse = [
        [d / determinant, -c / determinant, (c * f - d * e) / determinant],
        [-b / determinant, a / determinant, (b * e - a * f) / determinant],
    ];
    inverse
        .iter()
        .flatten()
        .all(|value| value.is_finite())
        .then_some(inverse)
}
