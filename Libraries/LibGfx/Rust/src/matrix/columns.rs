/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::simd::{Doubles as Column, pack_doubles, pack_floats, unpack_doubles, unpack_floats};

// Put the cofactors of a column in consecutive lanes. This produces a row of the adjugate directly
// and lets each pair of columns share its 2x2 determinants across two rows.
#[inline(always)]
fn adjugate<T: super::MatrixElement, V, const N: usize>(
    [a, b, c, d]: [[T; 4]; 4],
    pack: impl Fn([T; N]) -> V,
    unpack: impl Fn(V) -> [T; N],
) -> [[T; 4]; 4]
where
    V: Copy + core::ops::Add<Output = V> + core::ops::Mul<Output = V> + core::ops::Sub<Output = V>,
{
    let mut result = [[T::ZERO; 4]; 4];
    for group in 0..4 / N {
        let start = group * N;
        let load = |values: [T; 4]| pack(std::array::from_fn(|i| values[start + i]));
        // Each lane skips one row of this column, leaving the other three in order.
        let column = |i: usize| {
            [
                load([b[i], a[i], a[i], a[i]]),
                load([c[i], c[i], b[i], b[i]]),
                load([d[i], d[i], d[i], c[i]]),
            ]
        };
        let [p, q, r, s] = [column(0), column(1), column(2), column(3)];
        let cofactors = |u: [V; 3], v: [V; 3], w: [V; 3], signs| {
            let x = u[0] * (v[1] * w[2] - w[1] * v[2]);
            let y = v[0] * (u[1] * w[2] - w[1] * u[2]);
            let z = w[0] * (u[1] * v[2] - v[1] * u[2]);
            // Start the minors at positive zero before applying their signs.
            unpack((load([T::ZERO; 4]) + (x - y + z)) * signs)
        };
        let one = T::ONE;
        let even = load([one, -one, one, -one]);
        let odd = load([-one, one, -one, one]);
        result[0][start..start + N].copy_from_slice(&cofactors(q, r, s, even));
        result[1][start..start + N].copy_from_slice(&cofactors(p, r, s, odd));
        result[2][start..start + N].copy_from_slice(&cofactors(p, q, s, even));
        result[3][start..start + N].copy_from_slice(&cofactors(p, q, r, odd));
    }
    result
}

#[inline(always)]
pub(super) fn adjugate_f32(rows: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    adjugate(rows, pack_floats, unpack_floats)
}

#[inline(always)]
pub(super) fn adjugate_f64(rows: [[f64; 4]; 4]) -> [[f64; 4]; 4] {
    adjugate(rows, pack_doubles, unpack_doubles)
}

// Apply a transform to several rows at a time. Each vector holds one column
// of those rows, so every operation on a coordinate is lane-wise.
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
#[inline(always)]
pub(super) fn map_columns(rows: [[f64; 4]; 4], apply: impl Fn([Column; 4]) -> [Column; 4]) -> [[f64; 4]; 4] {
    use core::arch::aarch64::{float64x2x4_t, vld4q_f64, vst4q_f64};

    let mut result = [[0.0; 4]; 4];
    // LD4 and ST4 transpose two rows as part of the load and store.
    for offset in [0, 8] {
        // SAFETY: NEON is enabled. Both slices contain at least eight doubles.
        unsafe {
            let float64x2x4_t(a, b, c, d) = vld4q_f64(rows.as_flattened()[offset..].as_ptr());
            let [a, b, c, d] = apply([Column(a), Column(b), Column(c), Column(d)]);
            vst4q_f64(
                result.as_flattened_mut()[offset..].as_mut_ptr(),
                float64x2x4_t(a.0, b.0, c.0, d.0),
            );
        }
    }
    result
}

#[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
#[inline(always)]
pub(super) fn map_columns(mut rows: [[f64; 4]; 4], apply: impl Fn([Column; 4]) -> [Column; 4]) -> [[f64; 4]; 4] {
    use crate::simd::DOUBLE_LANES;

    for group in rows.as_chunks_mut::<DOUBLE_LANES>().0 {
        let columns = std::array::from_fn(|i| pack_doubles(std::array::from_fn(|j| group[j][i])));
        let mapped = apply(columns).map(unpack_doubles);
        for (j, row) in group.iter_mut().enumerate() {
            *row = std::array::from_fn(|i| mapped[i][j]);
        }
    }
    rows
}
