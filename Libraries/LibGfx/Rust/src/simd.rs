/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Small groups of independent calculations. Use the vector width enabled by
//! the build target, with the same arithmetic on a scalar for other targets.

#[cfg(any(
    all(target_arch = "aarch64", target_feature = "neon"),
    all(target_arch = "x86_64", target_feature = "sse2")
))]
mod lanes {
    #[cfg(target_arch = "aarch64")]
    use core::arch::aarch64::{
        float32x4_t as FloatVector, float64x2_t as DoubleVector, vaddq_f32 as add_f32, vaddq_f64 as add_f64,
        vdivq_f64 as div_f64, vdupq_n_f64 as broadcast, vmulq_f32 as mul_f32, vmulq_f64 as mul_f64,
        vsqrtq_f64 as sqrt_f64, vsubq_f32 as sub_f32, vsubq_f64 as sub_f64,
    };
    #[cfg(target_arch = "x86_64")]
    use core::arch::x86_64::{
        __m128 as FloatVector, _mm_add_ps as add_f32, _mm_mul_ps as mul_f32, _mm_sub_ps as sub_f32,
    };
    #[cfg(all(target_arch = "x86_64", not(target_feature = "avx")))]
    use core::arch::x86_64::{
        __m128d as DoubleVector, _mm_add_pd as add_f64, _mm_div_pd as div_f64, _mm_mul_pd as mul_f64,
        _mm_set1_pd as broadcast, _mm_sqrt_pd as sqrt_f64, _mm_sub_pd as sub_f64,
    };
    #[cfg(all(target_arch = "x86_64", target_feature = "avx"))]
    use core::arch::x86_64::{
        __m256d as DoubleVector, _mm256_add_pd as add_f64, _mm256_div_pd as div_f64, _mm256_mul_pd as mul_f64,
        _mm256_set1_pd as broadcast, _mm256_sqrt_pd as sqrt_f64, _mm256_sub_pd as sub_f64,
    };

    #[derive(Clone, Copy)]
    pub(crate) struct Doubles(pub(crate) DoubleVector);

    #[derive(Clone, Copy)]
    pub(crate) struct Floats(FloatVector);

    pub(crate) const DOUBLE_LANES: usize = size_of::<DoubleVector>() / size_of::<f64>();

    #[inline(always)]
    pub(crate) fn pack_doubles(values: [f64; DOUBLE_LANES]) -> Doubles {
        // SAFETY: Both types contain exactly DOUBLE_LANES doubles and accept all bit patterns.
        Doubles(unsafe { core::mem::transmute::<[f64; DOUBLE_LANES], DoubleVector>(values) })
    }

    #[inline(always)]
    pub(crate) fn unpack_doubles(vector: Doubles) -> [f64; DOUBLE_LANES] {
        // SAFETY: As above, in the opposite direction.
        unsafe { core::mem::transmute::<DoubleVector, [f64; DOUBLE_LANES]>(vector.0) }
    }

    #[inline(always)]
    pub(crate) fn pack_floats(values: [f32; 4]) -> Floats {
        // SAFETY: Both types contain exactly four floats and accept all bit patterns.
        Floats(unsafe { core::mem::transmute::<[f32; 4], FloatVector>(values) })
    }

    #[inline(always)]
    pub(crate) fn unpack_floats(vector: Floats) -> [f32; 4] {
        // SAFETY: As above, in the opposite direction.
        unsafe { core::mem::transmute::<FloatVector, [f32; 4]>(vector.0) }
    }

    impl Doubles {
        #[inline(always)]
        pub(crate) fn sqrt(self) -> Self {
            // SAFETY: The target enables the selected instruction.
            Self(unsafe { sqrt_f64(self.0) })
        }
    }

    impl From<f64> for Doubles {
        #[inline(always)]
        fn from(value: f64) -> Self {
            // SAFETY: The target enables the selected instruction.
            Self(unsafe { broadcast(value) })
        }
    }

    macro_rules! binary_operation {
        ($type:ty, $trait:ident, $op:ident, $name:ident) => {
            impl core::ops::$trait for $type {
                type Output = Self;

                #[inline(always)]
                fn $op(self, other: Self) -> Self {
                    // SAFETY: The target enables the selected instruction.
                    Self(unsafe { $name(self.0, other.0) })
                }
            }
        };
    }

    binary_operation!(Doubles, Add, add, add_f64);
    binary_operation!(Doubles, Sub, sub, sub_f64);
    binary_operation!(Doubles, Mul, mul, mul_f64);
    binary_operation!(Doubles, Div, div, div_f64);
    binary_operation!(Floats, Add, add, add_f32);
    binary_operation!(Floats, Sub, sub, sub_f32);
    binary_operation!(Floats, Mul, mul, mul_f32);

    impl core::ops::Mul<f64> for Doubles {
        type Output = Self;

        #[inline(always)]
        fn mul(self, factor: f64) -> Self {
            self * Self::from(factor)
        }
    }
}

#[cfg(not(any(
    all(target_arch = "aarch64", target_feature = "neon"),
    all(target_arch = "x86_64", target_feature = "sse2")
)))]
mod lanes {
    pub(crate) type Doubles = f64;
    pub(crate) const DOUBLE_LANES: usize = 1;

    pub(crate) fn pack_doubles([value]: [f64; DOUBLE_LANES]) -> Doubles {
        value
    }

    pub(crate) fn unpack_doubles(value: Doubles) -> [f64; DOUBLE_LANES] {
        [value]
    }

    pub(crate) fn pack_floats([value]: [f32; 1]) -> f32 {
        value
    }

    pub(crate) fn unpack_floats(value: f32) -> [f32; 1] {
        [value]
    }
}

pub(crate) use lanes::*;
