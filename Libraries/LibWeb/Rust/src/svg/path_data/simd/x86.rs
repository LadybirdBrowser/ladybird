/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Layout, Masks, Unit};
use std::arch::x86_64::*;

impl Masks {
    #[inline(always)]
    pub(super) fn refill<T: Unit>(&mut self, input: &[T]) -> Option<()> {
        let input_block = input.first_chunk::<64>()?;
        *self = Self {
            remaining: input.len(),
            ..Self::default()
        };
        for i in (0..64).step_by(16) {
            let bytes = T::block(input_block[i..].first_chunk().unwrap());
            // SAFETY: SSE2 is always present on x86-64. The array holds 16 bytes.
            unsafe {
                let data = _mm_loadu_si128(bytes.as_ptr().cast());
                let equal = |c| _mm_cmpeq_epi8(data, _mm_set1_epi8(c as i8));
                let bits = |v| (_mm_movemask_epi8(v) as u64) << i;
                // Unsigned saturating subtraction leaves zero only for digits.
                let digits = _mm_sub_epi8(data, _mm_set1_epi8(b'0' as i8));
                let valid = _mm_cmpeq_epi8(_mm_subs_epu8(digits, _mm_set1_epi8(9)), _mm_setzero_si128());
                self.non_digits |= bits(valid) ^ (0xffff << i);
                self.separators |= bits(_mm_or_si128(valid, equal(b'.'))) ^ (0xffff << i);
                self.skip |= bits(_mm_or_si128(equal(b' '), equal(b',')));
            }
        }
        Some(())
    }
}

#[inline]
#[target_feature(enable = "ssse3")]
pub(super) fn coordinates(bytes: [u8; 16], a: &Layout, b: &Layout, offset: u8, scale: [f32; 2]) -> [f32; 2] {
    // SAFETY: SSSE3 is enabled. Both index loads are eight bytes and the input load is 16 bytes.
    unsafe {
        let data = _mm_loadu_si128(bytes.as_ptr().cast());
        let digits = _mm_sub_epi8(data, _mm_set1_epi8(b'0' as i8));
        let low = _mm_loadl_epi64(a.indices.as_ptr().cast());
        let high = _mm_add_epi8(_mm_loadl_epi64(b.indices.as_ptr().cast()), _mm_set1_epi8(offset as i8));
        let packed = _mm_shuffle_epi8(digits, _mm_unpacklo_epi64(low, high));
        // Reduce 8 digits to 4 pairs, 2 groups of four, then one integer per coordinate.
        let pairs = _mm_maddubs_epi16(packed, _mm_set1_epi16(0x010a));
        let groups = _mm_madd_epi16(pairs, _mm_set1_epi32(0x00010064));
        let values = _mm_madd_epi16(_mm_packs_epi32(groups, groups), _mm_set1_epi32(0x00012710));
        let point = _mm_div_ps(_mm_cvtepi32_ps(values), _mm_setr_ps(scale[0], scale[1], 1., 1.));
        let mut result = [0.; 4];
        _mm_storeu_ps(result.as_mut_ptr(), point);
        [result[0], result[1]]
    }
}
