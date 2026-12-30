/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::geometry::{FloatPoint, FloatRect, vector_length};
use crate::simd::Doubles as Column;
use zerocopy::{Immutable, IntoBytes, TryFromBytes};

mod columns;

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C)]
pub struct AffineTransform {
    pub values: [f32; 6],
}

impl Default for AffineTransform {
    fn default() -> Self {
        Self::identity()
    }
}

impl AffineTransform {
    pub const fn identity() -> Self {
        Self {
            values: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        }
    }

    pub const fn new(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> Self {
        Self {
            values: [a, b, c, d, e, f],
        }
    }

    pub fn a(self) -> f32 {
        self.values[0]
    }
    pub fn b(self) -> f32 {
        self.values[1]
    }
    pub fn c(self) -> f32 {
        self.values[2]
    }
    pub fn d(self) -> f32 {
        self.values[3]
    }
    pub fn e(self) -> f32 {
        self.values[4]
    }
    pub fn f(self) -> f32 {
        self.values[5]
    }

    pub fn is_identity(self) -> bool {
        self.values == Self::identity().values
    }

    pub fn is_identity_or_translation(self) -> bool {
        self.a() == 1.0 && self.b() == 0.0 && self.c() == 0.0 && self.d() == 1.0
    }

    pub fn is_whole_pixel_translation(self) -> bool {
        self.is_identity_or_translation() && self.e().fract() == 0.0 && self.f().fract() == 0.0
    }

    pub fn determinant(self) -> f32 {
        self.a() * self.d() - self.b() * self.c()
    }

    pub fn inverse(self) -> Option<Self> {
        let det = self.determinant();
        if det == 0.0 {
            return None;
        }
        Some(Self::new(
            self.d() / det,
            -self.b() / det,
            -self.c() / det,
            self.a() / det,
            (self.c() * self.f() - self.d() * self.e()) / det,
            (self.b() * self.e() - self.a() * self.f()) / det,
        ))
    }

    #[inline]
    pub fn x_scale(self) -> f32 {
        if self.b() == 0.0 && !self.a().is_nan() {
            return self.a().abs();
        }
        vector_length(self.a(), self.b())
    }

    #[inline]
    pub fn y_scale(self) -> f32 {
        if self.c() == 0.0 && !self.d().is_nan() {
            return self.d().abs();
        }
        vector_length(self.c(), self.d())
    }

    pub fn translated(mut self, x: f32, y: f32) -> Self {
        if self.is_identity_or_translation() {
            self.values[4] += x;
            self.values[5] += y;
            return self;
        }
        self.values[4] += x * self.a() + y * self.c();
        self.values[5] += x * self.b() + y * self.d();
        self
    }

    pub fn scaled(mut self, x: f32, y: f32) -> Self {
        self.values[0] *= x;
        self.values[1] *= x;
        self.values[2] *= y;
        self.values[3] *= y;
        self
    }

    pub fn map_point(self, point: FloatPoint) -> FloatPoint {
        FloatPoint {
            x: self.a() * point.x + self.c() * point.y + self.e(),
            y: self.b() * point.x + self.d() * point.y + self.f(),
        }
    }

    #[inline]
    pub fn map_rect(self, rect: FloatRect) -> FloatRect {
        if self.is_identity_or_translation() {
            if self.e() == 0.0 && self.f() == 0.0 {
                return rect;
            }
            return rect.translated(self.e(), self.f());
        }
        let p1 = self.map_point(rect.top_left());
        let p2 = self.map_point(rect.top_right());
        let p3 = self.map_point(rect.bottom_right());
        let p4 = self.map_point(rect.bottom_left());
        let left = p1.x.min(p2.x).min(p3.x.min(p4.x));
        let top = p1.y.min(p2.y).min(p3.y.min(p4.y));
        let right = p1.x.max(p2.x).max(p3.x.max(p4.x));
        let bottom = p1.y.max(p2.y).max(p3.y.max(p4.y));
        FloatRect::new(left, top, right - left, bottom - top)
    }
}

/// A number that the elements of a Matrix4x4 can be: f32 or f64.
pub trait MatrixElement:
    Copy
    + PartialEq
    + PartialOrd
    + core::ops::Add<Output = Self>
    + core::ops::Sub<Output = Self>
    + core::ops::Mul<Output = Self>
    + core::ops::Div<Output = Self>
    + core::ops::Neg<Output = Self>
{
    const ZERO: Self;
    const ONE: Self;
    const EPSILON: Self;

    fn abs(self) -> Self;
    fn is_finite(self) -> bool;
    fn sincos(self) -> (Self, Self);

    fn adjugate(rows: [[Self; 4]; 4]) -> [[Self; 4]; 4];
}

macro_rules! matrix_element {
    ($type:ty, $sincos:path, $adjugate:ident) => {
        impl MatrixElement for $type {
            const ZERO: Self = 0.0;
            const ONE: Self = 1.0;
            const EPSILON: Self = <$type>::EPSILON;

            fn abs(self) -> Self {
                <$type>::abs(self)
            }

            fn is_finite(self) -> bool {
                <$type>::is_finite(self)
            }

            #[inline]
            fn sincos(self) -> (Self, Self) {
                $sincos(self)
            }

            #[inline(always)]
            fn adjugate(rows: [[Self; 4]; 4]) -> [[Self; 4]; 4] {
                columns::$adjugate(rows)
            }
        }
    };
}

matrix_element!(f32, crate::trigonometry::sincos, adjugate_f32);
matrix_element!(f64, crate::trigonometry::sincos_f64, adjugate_f64);

/// A 4x4 matrix stored in row-major order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix4x4<T> {
    pub elements: [[T; 4]; 4],
}

pub type DoubleMatrix4x4 = Matrix4x4<f64>;

impl<T: MatrixElement> Matrix4x4<T> {
    pub const fn identity() -> Self {
        Self {
            elements: [
                [T::ONE, T::ZERO, T::ZERO, T::ZERO],
                [T::ZERO, T::ONE, T::ZERO, T::ZERO],
                [T::ZERO, T::ZERO, T::ONE, T::ZERO],
                [T::ZERO, T::ZERO, T::ZERO, T::ONE],
            ],
        }
    }

    // Spell out all four rows so the compiler can keep them in registers and
    // vectorize across columns, including for double precision matrices.
    #[inline(always)]
    fn map_rows(self, row: impl Fn([T; 4]) -> [T; 4]) -> Self {
        let [a, b, c, d] = self.elements;
        Self {
            elements: [row(a), row(b), row(c), row(d)],
        }
    }

    #[inline(always)]
    pub fn multiplied(self, other: Self) -> Self {
        let [a, b, c, d] = other.elements;
        self.map_rows(|[x, y, z, w]| {
            let dot = |i: usize| x * a[i] + y * b[i] + z * c[i] + w * d[i];
            [dot(0), dot(1), dot(2), dot(3)]
        })
    }

    pub fn determinant(self) -> T {
        let [a, b, c, d] = self.elements;
        let m = minors(b, c, d);
        T::ZERO + (a[0] * m[0] - a[1] * m[1] + a[2] * m[2] - a[3] * m[3])
    }

    pub fn first_minor(self, skip_row: usize, skip_column: usize) -> T {
        assert!(skip_row < 4 && skip_column < 4);
        let row = |index: usize| self.elements[index + usize::from(index >= skip_row)];
        T::ZERO + minors(row(0), row(1), row(2))[skip_column]
    }

    pub fn is_invertible(self) -> bool {
        self.determinant() != T::ZERO
    }

    pub fn adjugate(self) -> Self {
        Self {
            elements: T::adjugate(self.elements),
        }
    }

    pub fn inverse(self) -> Option<Self> {
        let [a, b, _, _] = self.elements;
        if self.is_2d_affine() {
            // Discard the identity rows for z and w. A non-finite translation or determinant can
            // turn an omitted product with zero into NaN, so use the full expansion in that case.
            let determinant = a[0] * b[1] - a[1] * b[0];
            if determinant.is_finite() && a[3].is_finite() && b[3].is_finite() {
                if determinant == T::ZERO {
                    return None;
                }
                // DOMMatrix exposes the signs of zeros. Start the minors at +0 and apply the
                // alternating cofactor signs before division, just as in the general case.
                let zero = T::ZERO / determinant;
                let x = a[3] * b[1] - a[1] * b[3];
                let y = a[3] * b[0] - a[0] * b[3];
                return Some(Self {
                    elements: [
                        [T::ZERO + b[1], -(T::ZERO + a[1]), T::ZERO, -(T::ZERO + x)].map(|value| value / determinant),
                        [-(T::ZERO + b[0]), T::ZERO + a[0], -T::ZERO, T::ZERO + y].map(|value| value / determinant),
                        [zero, -zero, T::ONE, -zero],
                        [-zero, zero, -zero, T::ONE],
                    ],
                });
            }
        }

        // The first column already contains the signed minors needed for the determinant.
        let adjugate = self.adjugate();
        let [p, q, r, s] = adjugate.elements;
        let determinant = a[0] * p[0] + a[1] * q[0] + a[2] * r[0] + a[3] * s[0];
        if determinant == T::ZERO {
            return None;
        }
        Some(Self {
            elements: adjugate.elements.map(|row| row.map(|value| value / determinant)),
        })
    }

    #[inline(always)]
    pub fn map_vector4(self, [x, y, z, w]: [T; 4]) -> [T; 4] {
        let dot = |[a, b, c, d]: [T; 4]| a * x + b * y + c * z + d * w;
        let [a, b, c, d] = self.elements;
        [dot(a), dot(b), dot(c), dot(d)]
    }

    pub fn is_2d_affine(self) -> bool {
        let m = &self.elements;
        m[0][2] == T::ZERO
            && m[1][2] == T::ZERO
            && m[2][0] == T::ZERO
            && m[2][1] == T::ZERO
            && m[2][2] == T::ONE
            && m[2][3] == T::ZERO
            && m[3][0] == T::ZERO
            && m[3][1] == T::ZERO
            && m[3][2] == T::ZERO
            && m[3][3] == T::ONE
    }

    pub fn translation(x: T, y: T, z: T) -> Self {
        let (o, l) = (T::ZERO, T::ONE);
        Self {
            elements: [[l, o, o, x], [o, l, o, y], [o, o, l, z], [o, o, o, l]],
        }
    }

    pub fn scale(x: T, y: T, z: T) -> Self {
        let (o, l) = (T::ZERO, T::ONE);
        Self {
            elements: [[x, o, o, o], [o, y, o, o], [o, o, z, o], [o, o, o, l]],
        }
    }

    #[inline(always)]
    fn rotation_components(angle: T) -> (T, T) {
        if angle == T::ZERO {
            return (T::ZERO, T::ONE);
        }
        let (s, c) = angle.sincos();
        let snap = |value: T| if value.abs() < T::EPSILON { T::ZERO } else { value };
        (snap(s), snap(c))
    }

    /// The rotation of `angle` radians about `axis`, with a sine or cosine below the epsilon of the type snapped to
    /// zero so right angles produce exact zeros.
    #[inline(always)]
    pub fn rotation(axis: [T; 3], angle: T) -> Self {
        let (s, c) = Self::rotation_components(angle);
        let (o, l) = (T::ZERO, T::ONE);
        // NB: A rotation about x, y or z is built directly, since the general form below puts (1 - c) + c on the
        //     diagonal for the axis, which rounds to a neighbor of one for many angles. A rotation in the plane would
        //     then fail every check for an exact 2D affine matrix.
        if axis == [o, o, l] {
            return Self {
                elements: [[c, o - s, o, o], [s, c, o, o], [o, o, l, o], [o, o, o, l]],
            };
        }
        if axis == [l, o, o] {
            return Self {
                elements: [[l, o, o, o], [o, c, o - s, o], [o, s, c, o], [o, o, o, l]],
            };
        }
        if axis == [o, l, o] {
            return Self {
                elements: [[c, o, s, o], [o, l, o, o], [o - s, o, c, o], [o, o, o, l]],
            };
        }
        let t = l - c;
        let [x, y, z] = axis;
        Self {
            elements: [
                [t * x * x + c, t * x * y - z * s, t * x * z + y * s, o],
                [t * x * y + z * s, t * y * y + c, t * y * z - x * s, o],
                [t * x * z - y * s, t * y * z + x * s, t * z * z + c, o],
                [o, o, o, l],
            ],
        }
    }
}

// Compose transforms used by DOMMatrix in double precision. Keep columns in
// registers for the entire sequence, including both translations of a scale
// about a point and all three rotations of rotateSelf().
impl DoubleMatrix4x4 {
    #[inline(always)]
    fn map_columns(&self, apply: impl Fn([Column; 4]) -> [Column; 4]) -> Self {
        Self {
            elements: columns::map_columns(self.elements, apply),
        }
    }

    // Products with zero still affect signs of zeros and propagate NaNs.
    // Share them between the columns of a translation or scale.
    #[inline(always)]
    fn off_diagonal_terms(columns: [Column; 4]) -> [Column; 4] {
        let [a, b, c, d] = columns.map(|value| value * 0.0);
        [b + (c + d), a + (c + d), (a + b) + d, (a + b) + c]
    }

    #[inline(always)]
    fn translate(columns: [Column; 4], [x, y, z]: [f64; 3]) -> [Column; 4] {
        let [a, b, c, d] = columns;
        let [u, v, w, _] = Self::off_diagonal_terms(columns);
        [a + u, b + v, c + w, a * x + b * y + c * z + d]
    }

    #[inline(always)]
    fn scale_columns(columns: [Column; 4], [x, y, z]: [f64; 3]) -> [Column; 4] {
        let [a, b, c, d] = columns;
        let [p, q, r, s] = Self::off_diagonal_terms(columns);
        [a * x + p, b * y + q, c * z + r, d + s]
    }

    #[inline(always)]
    pub fn translated(&self, x: f64, y: f64, z: f64) -> Self {
        self.map_columns(|columns| Self::translate(columns, [x, y, z]))
    }

    #[inline(always)]
    pub fn scaled(&self, x: f64, y: f64, z: f64) -> Self {
        self.map_columns(|columns| Self::scale_columns(columns, [x, y, z]))
    }

    /// Post-multiply by the translation to the origin, the scale, and the opposite translation.
    #[inline(always)]
    pub fn scaled_about(&self, scale: [f64; 3], origin: [f64; 3]) -> Self {
        self.map_columns(|columns| {
            let moved = Self::translate(columns, origin);
            let scaled = Self::scale_columns(moved, scale);
            Self::translate(scaled, origin.map(|value| -value))
        })
    }

    #[inline(always)]
    fn skew(mut columns: [Column; 4], [i, j, k]: [usize; 3], x: f64, y: f64) -> [Column; 4] {
        let [a, b, c, d] = [columns[i], columns[j], columns[k], columns[3]];
        let [_, _, r, s] = Self::off_diagonal_terms([a, b, c, d]);
        let zero = c * 0.0 + d * 0.0;
        columns[i] = a + (b * y + zero);
        columns[j] = b + (a * x + zero);
        columns[k] = c + r;
        columns[3] = d + s;
        columns
    }

    /// Post-multiply by a skew with the given horizontal and vertical tangents.
    #[inline(always)]
    pub fn skewed(&self, x: f64, y: f64) -> Self {
        self.map_columns(|columns| Self::skew(columns, [0, 1, 2], x, y))
    }

    /// Apply the three shears of a decomposed transform in YZ, XZ, XY order.
    #[inline(always)]
    pub fn skewed_3d(&self, [xy, xz, yz]: [f64; 3]) -> Self {
        if xy == 0.0 && xz == 0.0 && yz == 0.0 {
            return *self;
        }
        self.map_columns(|mut columns| {
            if yz != 0.0 {
                columns = Self::skew(columns, [1, 2, 0], yz, 0.0);
            }
            if xz != 0.0 {
                columns = Self::skew(columns, [0, 2, 1], xz, 0.0);
            }
            if xy != 0.0 {
                columns = Self::skew(columns, [0, 1, 2], xy, 0.0);
            }
            columns
        })
    }

    // The (i,j) plane rotates around axis k. Only the two columns in that
    // plane contribute nonzero products to each other.
    #[inline(always)]
    fn rotate(mut columns: [Column; 4], i: usize, j: usize, k: usize, (sine, cosine): (f64, f64)) -> [Column; 4] {
        let [a, b, c, d] = [columns[i], columns[j], columns[k], columns[3]];
        let in_plane = a * 0.0 + b * 0.0;
        let out_of_plane = c * 0.0 + d * 0.0;
        columns[i] = a * cosine + b * sine + out_of_plane;
        columns[j] = a * (0.0 - sine) + b * cosine + out_of_plane;
        columns[k] = c + (in_plane + d * 0.0);
        columns[3] = d + (in_plane + c * 0.0);
        columns
    }

    #[inline(always)]
    pub fn rotated_z(&self, angle: f64) -> Self {
        let rotation = Self::rotation_components(angle);
        self.map_columns(|columns| Self::rotate(columns, 0, 1, 2, rotation))
    }

    /// Post-multiply by rotations about z, y and x, in that order. Angles are in radians.
    #[inline(always)]
    pub fn rotated_xyz(&self, x: f64, y: f64, z: f64) -> Self {
        let z = Self::rotation_components(z);
        if x == 0.0 && y == 0.0 {
            // The common 2D rotation leaves two identity products. Together these
            // propagate a non-finite entry to the entire row and make zeros positive
            // unless every entry in the row has its sign bit set.
            return self.map_columns(|columns| {
                let rotated = Self::rotate(columns, 0, 1, 2, z);
                let [a, b, c, d] = rotated.map(|value| value * 0.0);
                let zero = (a + b) + (c + d);
                rotated.map(|value| value + zero)
            });
        }
        let y = Self::rotation_components(y);
        let x = Self::rotation_components(x);
        self.map_columns(|columns| {
            let columns = Self::rotate(columns, 0, 1, 2, z);
            let columns = Self::rotate(columns, 2, 0, 1, y);
            Self::rotate(columns, 1, 2, 0, x)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct FloatMatrix4x4 {
    pub elements: [[f32; 4]; 4],
}

impl Default for FloatMatrix4x4 {
    fn default() -> Self {
        Self::identity()
    }
}

impl From<FloatMatrix4x4> for DoubleMatrix4x4 {
    fn from(matrix: FloatMatrix4x4) -> Self {
        Self {
            elements: matrix.elements.map(|row| row.map(f64::from)),
        }
    }
}

impl From<Matrix4x4<f32>> for FloatMatrix4x4 {
    fn from(matrix: Matrix4x4<f32>) -> Self {
        Self {
            elements: matrix.elements,
        }
    }
}

impl FloatMatrix4x4 {
    fn generic(self) -> Matrix4x4<f32> {
        Matrix4x4 {
            elements: self.elements,
        }
    }

    pub const fn identity() -> Self {
        Self {
            elements: Matrix4x4::<f32>::identity().elements,
        }
    }

    #[inline]
    pub fn multiplied(self, other: Self) -> Self {
        self.generic().multiplied(other.generic()).into()
    }

    pub fn determinant(self) -> f32 {
        self.generic().determinant()
    }

    pub fn first_minor(self, skip_row: usize, skip_column: usize) -> f32 {
        self.generic().first_minor(skip_row, skip_column)
    }

    pub fn is_invertible(self) -> bool {
        self.generic().is_invertible()
    }

    pub fn adjugate(self) -> Self {
        self.generic().adjugate().into()
    }

    pub fn inverse(self) -> Option<Self> {
        self.generic().inverse().map(Self::from)
    }

    #[inline]
    pub fn map_vector4(self, vector: [f32; 4]) -> [f32; 4] {
        self.generic().map_vector4(vector)
    }

    #[inline]
    pub fn is_2d_affine(self) -> bool {
        self.generic().is_2d_affine()
    }

    pub fn extract_2d_affine(self) -> AffineTransform {
        let m = &self.elements;
        AffineTransform::new(m[0][0], m[1][0], m[0][1], m[1][1], m[0][3], m[1][3])
    }

    pub fn flattened(self) -> Self {
        let mut result = self;
        let m = &mut result.elements;
        m[0][2] = 0.0;
        m[1][2] = 0.0;
        m[3][2] = 0.0;
        m[2][0] = 0.0;
        m[2][1] = 0.0;
        m[2][2] = 1.0;
        m[2][3] = 0.0;
        if m[3][0] == 0.0 && m[3][1] == 0.0 && m[3][3] != 1.0 && m[3][3] > 0.0 {
            let scale = 1.0 / m[3][3];
            m[0][0] *= scale;
            m[0][1] *= scale;
            m[1][0] *= scale;
            m[1][1] *= scale;
            m[0][3] *= scale;
            m[1][3] *= scale;
            m[3][3] = 1.0;
        }
        result
    }

    pub fn is_back_face_visible(self) -> bool {
        // With an unchanged z coordinate the cofactor below equals the determinant.
        if self.elements[2] == [0.0, 0.0, 1.0, 0.0] {
            return false;
        }
        let determinant = self.determinant();
        if determinant == 0.0 {
            return false;
        }
        self.first_minor(2, 2) / determinant < 0.0
    }
}

pub fn map_rect_through_matrix(matrix: FloatMatrix4x4, rect: FloatRect, minimum_projection_w: f32) -> FloatRect {
    let map_corner = |point: FloatPoint| matrix.map_vector4([point.x, point.y, 0.0, 1.0]);
    let mapped_corners = [
        map_corner(rect.top_left()),
        map_corner(rect.top_right()),
        map_corner(rect.bottom_left()),
        map_corner(rect.bottom_right()),
    ];
    let all_corners_behind_eye_plane = mapped_corners.iter().all(|corner| corner[3] <= 0.0);
    let project_corner = |corner: [f32; 4]| -> FloatPoint {
        let w = if all_corners_behind_eye_plane {
            corner[3].min(-minimum_projection_w)
        } else {
            corner[3].max(minimum_projection_w)
        };
        FloatPoint {
            x: corner[0] / w,
            y: corner[1] / w,
        }
    };
    let top_left = project_corner(mapped_corners[0]);
    let top_right = project_corner(mapped_corners[1]);
    let bottom_left = project_corner(mapped_corners[2]);
    let bottom_right = project_corner(mapped_corners[3]);
    let left = top_left.x.min(top_right.x).min(bottom_left.x.min(bottom_right.x));
    let right = top_left.x.max(top_right.x).max(bottom_left.x.max(bottom_right.x));
    let top = top_left.y.min(top_right.y).min(bottom_left.y.min(bottom_right.y));
    let bottom = top_left.y.max(top_right.y).max(bottom_left.y.max(bottom_right.y));
    FloatRect::new(left, top, right - left, bottom - top)
}

/// The four 3x3 minors obtained by omitting each column in turn. Expanding along
/// the first row lets neighboring minors share the same 2x2 determinants.
#[inline(always)]
fn minors<T: MatrixElement>(a: [T; 4], b: [T; 4], c: [T; 4]) -> [T; 4] {
    let pair = |i: usize, j: usize| b[i] * c[j] - b[j] * c[i];
    let triple = |i: usize, j: usize, k: usize| a[i] * pair(j, k) - a[j] * pair(i, k) + a[k] * pair(i, j);
    [triple(1, 2, 3), triple(0, 2, 3), triple(0, 1, 3), triple(0, 1, 2)]
}

pub fn translation_matrix(x: f32, y: f32, z: f32) -> FloatMatrix4x4 {
    Matrix4x4::translation(x, y, z).into()
}

pub fn scale_matrix(x: f32, y: f32, z: f32) -> FloatMatrix4x4 {
    Matrix4x4::scale(x, y, z).into()
}

/// The rotation of `angle` radians about `axis`, with a sine or cosine below the f32 epsilon
/// snapped to zero so right angles produce exact zeros.
pub fn rotation_matrix(axis: [f32; 3], angle: f32) -> FloatMatrix4x4 {
    Matrix4x4::rotation(axis, angle).into()
}

pub fn perspective_matrix(distance: f32) -> FloatMatrix4x4 {
    FloatMatrix4x4 {
        elements: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, -1.0 / distance, 1.0],
        ],
    }
}

// Converts a CSS-pixel-space 4x4 matrix to device-pixel-space.
// - Translation column (column 3, rows 0-2) is scaled up by DPR
// - Perspective row (row 3, columns 0-2) is scaled down by DPR
// - All other elements are unaffected (the scale factors cancel out)
pub fn scale_matrix_for_device_pixels(mut matrix: FloatMatrix4x4, scale: f32) -> FloatMatrix4x4 {
    matrix.elements[0][3] *= scale;
    matrix.elements[1][3] *= scale;
    matrix.elements[2][3] *= scale;
    matrix.elements[3][0] /= scale;
    matrix.elements[3][1] /= scale;
    matrix.elements[3][2] /= scale;
    matrix
}

pub fn affine_to_matrix(transform: AffineTransform) -> FloatMatrix4x4 {
    let [a, b, c, d, e, f] = transform.values;
    FloatMatrix4x4 {
        elements: [
            [a, c, 0.0, e],
            [b, d, 0.0, f],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    }
}

pub fn translated_then_multiplied(translation: FloatPoint, other: AffineTransform) -> AffineTransform {
    let translated = AffineTransform {
        values: [1.0, 0.0, 0.0, 1.0, translation.x, translation.y],
    };
    multiply_affine(translated, other)
}

pub fn multiply_affine(lhs: AffineTransform, rhs: AffineTransform) -> AffineTransform {
    let [a, b, c, d, e, f] = lhs.values;
    let [oa, ob, oc, od, oe, of] = rhs.values;
    AffineTransform {
        values: [
            a * oa + c * ob,
            b * oa + d * ob,
            a * oc + c * od,
            b * oc + d * od,
            a * oe + c * of + e,
            b * oe + d * of + f,
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_matrix_approx_eq(actual: FloatMatrix4x4, expected: FloatMatrix4x4) {
        for i in 0..4 {
            for j in 0..4 {
                let difference = (actual.elements[i][j] - expected.elements[i][j]).abs();
                assert!(difference < 1e-5, "element [{i}][{j}]: {actual:?} != {expected:?}");
            }
        }
    }

    fn z_rotation_by_quarter_turn() -> FloatMatrix4x4 {
        FloatMatrix4x4 {
            elements: [
                [0.0, -1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }

    #[test]
    fn composing_transforms_matches_the_full_products() {
        type Matrix = DoubleMatrix4x4;
        let check = |actual: Matrix, expected: Matrix| {
            for (a, b) in actual
                .elements
                .as_flattened()
                .iter()
                .zip(expected.elements.as_flattened())
            {
                assert!(
                    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
                    "{actual:?} != {expected:?}"
                );
            }
        };
        for matrix in [
            Matrix::identity(),
            Matrix::translation(-1.0, -0.0, 0.0),
            Matrix {
                elements: [
                    [-2.0, -0.0, -3.0, -0.0],
                    [0.1, 0.2, 0.3, 0.4],
                    [4.0, -2.0, 6.0, 0.0],
                    [0.5, 0.0, -0.1, 1.0],
                ],
            },
            Matrix::scale(f64::MAX, f64::INFINITY, f64::NAN),
        ] {
            for [x, y, z] in [[0.0, -0.0, 0.5], [1.25, -2.0, -0.0], [f64::INFINITY, 2.0, 3.0]] {
                let translation = Matrix::translation(x, y, z);
                let scale = Matrix::scale(x, y, z);
                check(matrix.translated(x, y, z), matrix.multiplied(translation));
                check(matrix.scaled(x, y, z), matrix.multiplied(scale));
                let mut skew = Matrix::identity();
                skew.elements[0][1] = x;
                skew.elements[1][0] = y;
                check(matrix.skewed(x, y), matrix.multiplied(skew));
                let mut sheared = matrix;
                for (row, column, value) in [(1, 2, z), (0, 2, y), (0, 1, x)] {
                    if value != 0.0 {
                        let mut shear = Matrix::identity();
                        shear.elements[row][column] = value;
                        sheared = sheared.multiplied(shear);
                    }
                }
                check(matrix.skewed_3d([x, y, z]), sheared);
                check(
                    matrix.rotated_z(z),
                    matrix.multiplied(Matrix::rotation([0.0, 0.0, 1.0], z)),
                );
                check(
                    matrix.scaled_about([x, y, z], [z, y, x]),
                    matrix
                        .multiplied(Matrix::translation(z, y, x))
                        .multiplied(scale)
                        .multiplied(Matrix::translation(-z, -y, -x)),
                );
                check(
                    matrix.rotated_xyz(x, y, z),
                    matrix
                        .multiplied(Matrix::rotation([0.0, 0.0, 1.0], z))
                        .multiplied(Matrix::rotation([0.0, 1.0, 0.0], y))
                        .multiplied(Matrix::rotation([1.0, 0.0, 0.0], x)),
                );
            }
        }
    }

    #[test]
    fn adjugate_of_a_dense_matrix() {
        let matrix = FloatMatrix4x4 {
            elements: [
                [1.0, 2.0, 3.0, 4.0],
                [5.0, 6.0, 7.0, 8.0],
                [2.0, 6.0, 4.0, 8.0],
                [3.0, 1.0, 1.0, 2.0],
            ],
        };
        assert_eq!(
            matrix.adjugate().elements,
            [
                [-12.0, 4.0, -4.0, 24.0],
                [-60.0, 20.0, 16.0, -24.0],
                [12.0, 20.0, -20.0, -24.0],
                [42.0, -26.0, 8.0, 24.0],
            ]
        );
    }

    #[test]
    fn inverse_matches_individual_cofactors_including_signed_zeros() {
        for matrix in [
            DoubleMatrix4x4::identity(),
            DoubleMatrix4x4::scale(-2.0, 3.0, 1.0),
            DoubleMatrix4x4 {
                elements: [
                    [0.2, 0.3, 0.0, 5.2],
                    [-0.5, 1.1, 0.0, -4.7],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ],
            },
            DoubleMatrix4x4 {
                elements: [
                    [1.2, 2.0, 3.0, 4.0],
                    [5.1, 6.0, 7.0, 8.0],
                    [2.0, 6.0, 4.2, 8.0],
                    [3.0, 1.0, 1.0, 2.0],
                ],
            },
        ] {
            let determinant = matrix.determinant();
            let inverse = matrix.inverse().expect("test matrix is invertible");
            for row in 0..4 {
                for column in 0..4 {
                    let sign = if (row + column) % 2 == 0 { 1.0 } else { -1.0 };
                    let expected = sign * matrix.first_minor(column, row) / determinant;
                    assert_eq!(inverse.elements[row][column].to_bits(), expected.to_bits());
                }
            }
        }
    }

    #[test]
    fn non_finite_translation_propagates_through_inverse() {
        let matrix = DoubleMatrix4x4::translation(f64::INFINITY, 0.0, 0.0);
        assert!(matrix.determinant().is_nan());
        assert!(
            matrix
                .inverse()
                .unwrap()
                .elements
                .iter()
                .flatten()
                .all(|value| value.is_nan())
        );
    }

    #[test]
    fn inverse_of_translation_negates_the_offset() {
        assert_eq!(
            translation_matrix(2.0, 3.0, 4.0).inverse(),
            Some(translation_matrix(-2.0, -3.0, -4.0))
        );
    }

    #[test]
    fn inverse_of_scale_takes_reciprocals() {
        assert_eq!(
            scale_matrix(2.0, 4.0, 8.0).inverse(),
            Some(scale_matrix(0.5, 0.25, 0.125))
        );
    }

    #[test]
    fn singular_matrix_has_no_inverse() {
        let singular = scale_matrix(0.0, 1.0, 1.0);
        assert!(!singular.is_invertible());
        assert_eq!(singular.inverse(), None);
    }

    #[test]
    fn inverse_composes_to_identity() {
        let matrix = translation_matrix(10.0, 20.0, 0.0).multiplied(z_rotation_by_quarter_turn());
        let inverse = matrix.inverse().expect("rotation with translation is invertible");
        assert_matrix_approx_eq(matrix.multiplied(inverse), FloatMatrix4x4::identity());
        assert_matrix_approx_eq(inverse.multiplied(matrix), FloatMatrix4x4::identity());
    }

    #[test]
    fn map_vector4_multiplies_a_column_vector() {
        assert_eq!(
            translation_matrix(2.0, 3.0, 4.0).map_vector4([1.0, 1.0, 1.0, 1.0]),
            [3.0, 4.0, 5.0, 1.0]
        );
        assert_eq!(
            z_rotation_by_quarter_turn().map_vector4([1.0, 0.0, 0.0, 1.0]),
            [0.0, 1.0, 0.0, 1.0]
        );
    }

    #[test]
    fn two_dimensional_affine_detection() {
        assert!(FloatMatrix4x4::identity().is_2d_affine());
        assert!(affine_to_matrix(AffineTransform::new(2.0, 0.0, 0.0, 2.0, 5.0, 6.0)).is_2d_affine());
        assert!(!perspective_matrix(100.0).is_2d_affine());
        assert!(!translation_matrix(0.0, 0.0, 1.0).is_2d_affine());
    }

    #[test]
    fn extracting_the_affine_part_round_trips() {
        let transform = AffineTransform::new(1.0, 2.0, 3.0, 4.0, 5.0, 6.0);
        assert_eq!(affine_to_matrix(transform).extract_2d_affine(), transform);
    }

    #[test]
    fn flattening_drops_the_z_axis() {
        assert_eq!(perspective_matrix(100.0).flattened(), FloatMatrix4x4::identity());
        assert_eq!(
            translation_matrix(1.0, 2.0, 3.0).flattened(),
            translation_matrix(1.0, 2.0, 0.0)
        );
    }

    #[test]
    fn flattening_normalizes_a_uniform_positive_w_scale() {
        let mut matrix = FloatMatrix4x4::identity();
        matrix.elements[3][3] = 2.0;
        matrix.elements[0][3] = 10.0;
        let expected = FloatMatrix4x4 {
            elements: [
                [0.5, 0.0, 0.0, 5.0],
                [0.0, 0.5, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        };
        assert_eq!(matrix.flattened(), expected);
    }

    #[test]
    fn flattening_preserves_a_non_positive_w_scale() {
        let mut matrix = FloatMatrix4x4::identity();
        matrix.elements[3][3] = -2.0;
        matrix.elements[0][3] = 10.0;
        assert_eq!(matrix.flattened(), matrix);
    }

    #[test]
    fn back_face_visibility() {
        assert!(!FloatMatrix4x4::identity().is_back_face_visible());
        assert!(!scale_matrix(-1.0, 1.0, 1.0).is_back_face_visible());
        assert!(scale_matrix(-1.0, 1.0, -1.0).is_back_face_visible());
        assert!(!scale_matrix(0.0, 1.0, -1.0).is_back_face_visible());
    }

    #[test]
    fn affine_inverse_undoes_the_mapping() {
        let transform = AffineTransform::new(2.0, 0.0, 0.0, 4.0, 10.0, 20.0);
        let inverse = transform.inverse().expect("scale with translation is invertible");
        assert_eq!(inverse, AffineTransform::new(0.5, 0.0, 0.0, 0.25, -5.0, -5.0));
        let point = FloatPoint { x: 3.0, y: 7.0 };
        assert_eq!(transform.map_point(point), FloatPoint { x: 16.0, y: 48.0 });
        assert_eq!(inverse.map_point(transform.map_point(point)), point);
        assert_eq!(AffineTransform::new(1.0, 2.0, 2.0, 4.0, 0.0, 0.0).inverse(), None);
    }

    #[test]
    fn affine_scales_are_the_column_lengths() {
        let rotation = AffineTransform::new(0.0, 1.0, -1.0, 0.0, 0.0, 0.0);
        assert_eq!(rotation.x_scale(), 1.0);
        assert_eq!(rotation.y_scale(), 1.0);
        let skewed = AffineTransform::new(3.0, 4.0, 0.0, 5.0, 0.0, 0.0);
        assert_eq!(skewed.x_scale(), 5.0);
        assert_eq!(skewed.y_scale(), 5.0);
    }

    #[test]
    fn column_lengths_round_once_at_float_midpoints() {
        // Rounding sqrt(x*x + y*y) to double and then to float rounds the
        // first column down and the second one up, both in the wrong direction.
        let transform = AffineTransform::new(
            f32::from_bits(0x3f80_0072),
            f32::from_bits(0x39b5_0544),
            f32::from_bits(0x3f80_0083),
            f32::from_bits(0x39b5_0550),
            0.0,
            0.0,
        );
        assert_eq!(transform.x_scale().to_bits(), 0x3f80_0073);
        assert_eq!(transform.y_scale().to_bits(), 0x3f80_0083);

        let tiny = f32::from_bits(1);
        let transform = AffineTransform::new(tiny, tiny, f32::MAX, f32::MAX, 0.0, 0.0);
        assert_eq!(transform.x_scale(), tiny);
        assert_eq!(transform.y_scale(), f32::INFINITY);
    }

    #[test]
    fn affine_map_rect_bounds_the_mapped_corners() {
        let rect = FloatRect::new(0.0, 0.0, 2.0, 1.0);
        assert_eq!(AffineTransform::identity().map_rect(rect), rect);
        assert_eq!(
            AffineTransform::new(1.0, 0.0, 0.0, 1.0, 5.0, 6.0).map_rect(rect),
            FloatRect::new(5.0, 6.0, 2.0, 1.0)
        );
        let rotation = AffineTransform::new(0.0, 1.0, -1.0, 0.0, 0.0, 0.0);
        assert_eq!(rotation.map_rect(rect), FloatRect::new(-1.0, 0.0, 1.0, 2.0));
    }

    #[test]
    fn projected_bounds_clamp_the_divisor_even_for_affine_matrices() {
        let rect = FloatRect::new(-4.0, 3.0, 6.0, 7.0);
        assert_eq!(
            map_rect_through_matrix(FloatMatrix4x4::identity(), rect, 2.0),
            FloatRect::new(-2.0, 1.5, 3.0, 3.5)
        );
        assert_eq!(
            map_rect_through_matrix(FloatMatrix4x4::identity(), rect, f32::NAN),
            rect
        );
    }

    #[test]
    fn projected_bounds_ignore_unordered_corners() {
        // A zero x coordinate produces NaN for the corresponding pair of corners.
        let rect = FloatRect::new(0.0, 1.0, 4.0, 2.0);
        let mut matrix = FloatMatrix4x4::identity();
        matrix.elements[0][0] = f32::INFINITY;
        let bounds = map_rect_through_matrix(matrix, rect, 0.0001);
        assert_eq!(bounds.x, f32::INFINITY);
        assert!(bounds.width.is_nan());
        assert_eq!((bounds.y, bounds.height), (1.0, 2.0));

        matrix.elements[0] = [1.0, 0.0, f32::INFINITY, 0.0];
        let bounds = map_rect_through_matrix(matrix, rect, 0.0001);
        assert!(bounds.x.is_nan() && bounds.width.is_nan());
        assert_eq!((bounds.y, bounds.height), (1.0, 2.0));
    }

    #[test]
    fn projecting_a_rect_through_an_affine_matrix_maps_it_directly() {
        let rect = FloatRect::new(0.0, 0.0, 2.0, 1.0);
        assert_eq!(map_rect_through_matrix(FloatMatrix4x4::identity(), rect, 0.0001), rect);
        assert_eq!(
            map_rect_through_matrix(translation_matrix(5.0, 6.0, 0.0), rect, 0.0001),
            FloatRect::new(5.0, 6.0, 2.0, 1.0)
        );
    }

    #[test]
    fn projecting_a_rect_entirely_behind_the_eye_plane_divides_through_negative_w() {
        let mut behind = FloatMatrix4x4::identity();
        behind.elements[3][3] = -1.0;
        let rect = FloatRect::new(0.0, 0.0, 2.0, 1.0);
        assert_eq!(
            map_rect_through_matrix(behind, rect, 0.0001),
            FloatRect::new(-2.0, -1.0, 2.0, 1.0)
        );
    }

    #[test]
    fn projecting_a_rect_crossing_the_eye_plane_clamps_the_corners_behind_it() {
        let mut crossing = FloatMatrix4x4::identity();
        crossing.elements[3][0] = -1.0;
        let rect = FloatRect::new(0.0, 0.0, 2.0, 1.0);
        assert_eq!(
            map_rect_through_matrix(crossing, rect, 0.5),
            FloatRect::new(0.0, 0.0, 4.0, 2.0)
        );
    }
}
