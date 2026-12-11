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

/// The texels around the part are transparent, so the filters of the quad at its edges read transparent texels.
const MARGIN: f64 = 2.0;

pub const MOST_SIDE: i32 = 8192;
pub const MOST_TEXELS: i64 = 4096 * 4096;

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

pub struct FlatRaster {
    pub width: i32,
    pub height: i32,
    /// Maps pixels to texels of the texture, as a matrix of the paint, see `canvas_state::mapped()`.
    pub to_space: FloatMatrix4x4,
    pub to_parent: FloatMatrix4x4,
    /// Whether the scale is lower than the projection asks, as the part needs more texels than a texture can hold.
    pub lowered: bool,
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

    /// The largest length that the projection gives to a unit of the plane at the points: the largest singular value
    /// of its Jacobian there.
    fn largest_scale(&self, points: &[[f64; 2]]) -> f64 {
        let h = &self.from_plane;
        points
            .iter()
            .map(|&[x, y]| {
                let [target_x, target_y, w] = apply(h, x, y);
                let (target_x, target_y) = (target_x / w, target_y / w);
                let a = (h[0][0] - target_x * h[2][0]) / w;
                let b = (h[0][1] - target_x * h[2][1]) / w;
                let c = (h[1][0] - target_y * h[2][0]) / w;
                let d = (h[1][1] - target_y * h[2][1]) / w;
                let sum = a * a + b * b + c * c + d * d;
                let determinant = a * d - b * c;
                ((sum + (sum * sum - 4.0 * determinant * determinant).max(0.0).sqrt()) / 2.0).sqrt()
            })
            .filter(|scale| scale.is_finite())
            .fold(0.0, f64::max)
    }

    /// The texture is at the scale of the near end, or lower where its side or texel count would exceed the limit.
    pub fn raster(&self, part: &[[f64; 2]], most_side: i32, most_texels: i64) -> Option<FlatRaster> {
        let left = part.iter().map(|point| point[0]).fold(f64::INFINITY, f64::min);
        let top = part.iter().map(|point| point[1]).fold(f64::INFINITY, f64::min);
        let right = part.iter().map(|point| point[0]).fold(f64::NEG_INFINITY, f64::max);
        let bottom = part.iter().map(|point| point[1]).fold(f64::NEG_INFINITY, f64::max);
        let (width, height) = (right - left, bottom - top);
        if !(width > 0.0 && height > 0.0 && width.is_finite() && height.is_finite()) {
            return None;
        }
        let scale = self.largest_scale(part);
        if scale <= 0.0 {
            return None;
        }
        let texels = |scale: f64| {
            (
                (width * scale + 2.0 * MARGIN).ceil(),
                (height * scale + 2.0 * MARGIN).ceil(),
            )
        };
        let fits = |(columns, rows): (f64, f64)| {
            columns <= f64::from(most_side) && rows <= f64::from(most_side) && columns * rows <= most_texels as f64
        };
        let mut scale = scale;
        let lowered = !fits(texels(scale));
        if lowered {
            let side = f64::from(most_side) - 2.0 * MARGIN - 1.0;
            scale = scale
                .min(side / width)
                .min(side / height)
                .min((most_texels as f64 / (width * height)).sqrt());
            while !fits(texels(scale)) && scale > f64::MIN_POSITIVE {
                scale *= 0.99;
            }
        }
        let (columns, rows) = texels(scale);
        if !(columns >= 1.0 && rows >= 1.0 && fits((columns, rows))) {
            return None;
        }
        let to_texels = [
            [scale, 0.0, MARGIN - left * scale],
            [0.0, scale, MARGIN - top * scale],
            [0.0, 0.0, 1.0],
        ];
        let from_texels = [
            [1.0 / scale, 0.0, left - MARGIN / scale],
            [0.0, 1.0 / scale, top - MARGIN / scale],
            [0.0, 0.0, 1.0],
        ];
        Some(FlatRaster {
            width: columns as i32,
            height: rows as i32,
            to_space: as_matrix(&multiply(&to_texels, &self.to_plane)),
            to_parent: as_matrix(&multiply(&self.from_plane, &from_texels)),
            lowered,
        })
    }
}

/// A band of the part of a plane that `visible_part()` gave: where its w is between `near_w` and `far_w`, without a
/// limit on a side that is None.
pub struct Band {
    pub part: Vec<[f64; 2]>,
    near_w: Option<f64>,
    far_w: Option<f64>,
}

const MOST_BANDS: usize = 8;

impl Plane {
    fn w_at(&self, [x, y]: [f64; 2]) -> f64 {
        let w = &self.from_plane[2];
        w[0] * x + w[1] * y + w[2]
    }

    /// The bands lie between lines of equal w. Projected scale can grow as 1/w² across the bands.
    pub fn bands(&self, part: &[[f64; 2]]) -> Vec<Band> {
        let nearest = part.iter().map(|point| self.w_at(*point)).fold(f64::INFINITY, f64::min);
        let farthest = part.iter().map(|point| self.w_at(*point)).fold(0.0, f64::max);
        if !(nearest > 0.0 && farthest.is_finite()) {
            return Vec::new();
        }
        let count = (ak::math::log2(farthest / nearest).ceil() as usize).clamp(1, MOST_BANDS);
        let factor = ak::math::pow(farthest / nearest, 1.0 / count as f64);
        let [a, b, c] = self.from_plane[2];
        (0..count)
            .filter_map(|index| {
                let near_w = (index > 0).then(|| nearest * factor.powi(index as i32));
                let far_w = (index + 1 < count).then(|| nearest * factor.powi(index as i32 + 1));
                let mut band = part.to_vec();
                if let Some(near_w) = near_w {
                    band = cut(&band, [a, b, c - near_w]);
                }
                if let Some(far_w) = far_w {
                    band = cut(&band, [-a, -b, far_w - c]);
                }
                (band.len() >= 3).then_some(Band {
                    part: band,
                    near_w,
                    far_w,
                })
            })
            .collect()
    }

    /// A point of the plane that a pixel shows has w = 1 / (g . pixel), where g is the last row of the inverse plane map.
    pub fn band_region(&self, band: &Band, clip: [f64; 4]) -> Vec<[f64; 2]> {
        let [left, top, right, bottom] = clip;
        let mut region = vec![[left, top], [right, top], [right, bottom], [left, bottom]];
        let [a, b, c] = self.to_plane[2];
        if let Some(near_w) = band.near_w {
            region = cut(&region, [-a, -b, 1.0 / near_w - c]);
        }
        if let Some(far_w) = band.far_w {
            region = cut(&region, [a, b, c - 1.0 / far_w]);
        }
        region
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

fn apply(m: &Matrix3, x: f64, y: f64) -> [f64; 3] {
    m.map(|row| row[0] * x + row[1] * y + row[2])
}

fn multiply(a: &Matrix3, b: &Matrix3) -> Matrix3 {
    std::array::from_fn(|row| std::array::from_fn(|column| (0..3).map(|k| a[row][k] * b[k][column]).sum()))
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
