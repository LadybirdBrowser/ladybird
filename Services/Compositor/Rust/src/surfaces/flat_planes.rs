/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The draws of a plane go into a texture in the space of the plane before the texture is projected into the parent.

use libgfx_rust::FloatMatrix4x4;

type Matrix3 = [[f64; 3]; 3];

/// The least w of a point of a plane that is drawn, as for the shapes of canvas_state.rs. A point with a smaller w is
/// behind the viewer, or too near to the plane of the viewer.
const NEAREST_W: f64 = 1.0 / 16384.0;

/// The largest distance from the origin in units of a plane that bounds a part of it whose content has no known
/// bounds.
const FARTHEST_UNIT: f64 = (1 << 22) as f64;

/// A change in w below this share over `LARGEST_REACH` units counts as floating-point error.
const W_TOLERANCE: f64 = 1e-4;
const LARGEST_REACH: f64 = 16384.0;

/// The share of the sum of the sizes of its terms that a term of perspective in the space of a plane is at most where
/// those terms cancel to the error of floats.
const CANCELLED_SHARE: f64 = 1e-6;

pub struct Plane {
    /// Maps a point of the plane (x, y, 1) to pixels in homogeneous form.
    from_plane: Matrix3,
    to_plane: Matrix3,
}

impl Plane {
    pub fn of(matrix: &FloatMatrix4x4) -> Option<Self> {
        let m = matrix.elements.map(|row| row.map(f64::from));
        let from_plane = [
            [m[0][0], m[0][1], m[0][3]],
            [m[1][0], m[1][1], m[1][3]],
            [m[3][0], m[3][1], m[3][3]],
        ];
        let to_plane = invert(&from_plane)?;
        Some(Self { from_plane, to_plane })
    }

    pub fn to_plane(&self) -> FloatMatrix4x4 {
        as_matrix(&self.to_plane)
    }

    /// The part of the plane in front of the viewer that the pixels of `clip`, as (left, top, right, bottom), show,
    /// within `content` in units of the plane where it is known: a convex polygon, empty where no such part is.
    pub fn visible_part(&self, clip: [f64; 4], content: Option<[f64; 4]>) -> Vec<[f64; 2]> {
        let [left, top, right, bottom] = clip;
        let [x, y, w] = &self.from_plane;
        let sides = [
            [w[0], w[1], w[2] - NEAREST_W],
            [x[0] - left * w[0], x[1] - left * w[1], x[2] - left * w[2]],
            [right * w[0] - x[0], right * w[1] - x[1], right * w[2] - x[2]],
            [y[0] - top * w[0], y[1] - top * w[1], y[2] - top * w[2]],
            [bottom * w[0] - y[0], bottom * w[1] - y[1], bottom * w[2] - y[2]],
        ];
        let [x0, y0, x1, y1] = content.unwrap_or([-FARTHEST_UNIT, -FARTHEST_UNIT, FARTHEST_UNIT, FARTHEST_UNIT]);
        let mut polygon = vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
        for side in sides {
            polygon = cut(&polygon, side);
            if polygon.len() < 3 {
                return Vec::new();
            }
        }
        polygon
    }
}

/// The product is computed in doubles, and without the perspective that only the error of floats gives.
pub fn in_plane_space(to_space: &FloatMatrix4x4, matrix: &FloatMatrix4x4) -> FloatMatrix4x4 {
    let (a, b) = (
        to_space.elements.map(|row| row.map(f64::from)),
        matrix.elements.map(|row| row.map(f64::from)),
    );
    let mut product: [[f64; 4]; 4] =
        std::array::from_fn(|row| std::array::from_fn(|column| (0..4).map(|k| a[row][k] * b[k][column]).sum()));
    let w = product[3][3];
    // Where the terms that make a term of perspective cancel to the error of floats, as near a plane seen edge-on, the
    // term is that error alone.
    let cancelled = |column: usize| {
        let terms: f64 = (0..4).map(|k| (a[3][k] * b[k][column]).abs()).sum();
        product[3][column].abs() <= CANCELLED_SHARE * terms
    };
    let small = (product[3][0].abs() + product[3][1].abs()) * LARGEST_REACH <= W_TOLERANCE * w.abs();
    if small || (cancelled(0) && cancelled(1)) {
        product[3][0] = 0.0;
        product[3][1] = 0.0;
    }
    FloatMatrix4x4 {
        elements: product.map(|row| row.map(|value| value as f32)),
    }
}

pub fn has_perspective(matrix: &FloatMatrix4x4) -> bool {
    matrix.elements[3][0] != 0.0 || matrix.elements[3][1] != 0.0
}

fn as_matrix(m: &Matrix3) -> FloatMatrix4x4 {
    let m = m.map(|row| row.map(|value| value as f32));
    FloatMatrix4x4 {
        elements: [
            [m[0][0], m[0][1], 0.0, m[0][2]],
            [m[1][0], m[1][1], 0.0, m[1][2]],
            [0.0, 0.0, 1.0, 0.0],
            [m[2][0], m[2][1], 0.0, m[2][2]],
        ],
    }
}

/// The inverse, or None where the matrix cannot be inverted within the error of floats.
fn invert(m: &Matrix3) -> Option<Matrix3> {
    let cofactor = |row: usize, column: usize| {
        let (r0, r1) = ((row + 1) % 3, (row + 2) % 3);
        let (c0, c1) = ((column + 1) % 3, (column + 2) % 3);
        m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0]
    };
    let determinant: f64 = (0..3).map(|column| m[0][column] * cofactor(0, column)).sum();
    // The determinant is at most the product of the lengths of the rows.
    let bound: f64 = m
        .iter()
        .map(|row| row.iter().map(|value| value * value).sum::<f64>().sqrt())
        .product();
    if !(determinant.is_finite() && determinant.abs() > 1e-15 * bound) {
        return None;
    }
    let inverse: Matrix3 = std::array::from_fn(|row| std::array::from_fn(|column| cofactor(column, row) / determinant));
    inverse
        .iter()
        .flatten()
        .all(|value| value.is_finite())
        .then_some(inverse)
}

/// The part of a convex polygon where a x + b y + c >= 0 holds.
fn cut(polygon: &[[f64; 2]], [a, b, c]: [f64; 3]) -> Vec<[f64; 2]> {
    let side = |point: &[f64; 2]| a * point[0] + b * point[1] + c;
    let mut kept = Vec::with_capacity(polygon.len() + 1);
    for (index, from) in polygon.iter().enumerate() {
        let to = &polygon[(index + 1) % polygon.len()];
        let (from_side, to_side) = (side(from), side(to));
        if from_side >= 0.0 {
            kept.push(*from);
        }
        if (from_side >= 0.0) != (to_side >= 0.0) {
            let t = from_side / (from_side - to_side);
            kept.push([from[0] + t * (to[0] - from[0]), from[1] + t * (to[1] - from[1])]);
        }
    }
    kept
}
