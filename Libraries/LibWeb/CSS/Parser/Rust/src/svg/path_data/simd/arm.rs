/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Layout, Masks, Unit};
use std::arch::aarch64::*;

#[inline(always)]
fn mask(blocks: [uint8x16_t; 4]) -> u64 {
    // SAFETY: NEON is enabled and the 16-byte load is in bounds.
    unsafe {
        let weights = vld1q_u8([1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128].as_ptr());
        let [a, b, c, d] = blocks.map(|block| vandq_u8(block, weights));
        let halves = vpaddq_u8(vpaddq_u8(a, b), vpaddq_u8(c, d));
        vgetq_lane_u64::<0>(vreinterpretq_u64_u8(vpaddq_u8(halves, halves)))
    }
}

impl Masks {
    #[inline(always)]
    pub(super) fn refill<T: Unit>(&mut self, input: &[T]) -> Option<()> {
        let bytes = input.first_chunk::<64>()?;
        // SAFETY: Each block contains 16 bytes.
        unsafe {
            let blocks = std::array::from_fn::<_, 4, _>(|i| {
                let bytes = T::block(bytes[16 * i..].first_chunk().unwrap());
                vld1q_u8(bytes.as_ptr())
            });
            let non_digits = blocks.map(|d| vcgtq_u8(vsubq_u8(d, vdupq_n_u8(b'0')), vdupq_n_u8(9)));
            let separators = std::array::from_fn(|i| vbicq_u8(non_digits[i], vceqq_u8(blocks[i], vdupq_n_u8(b'.'))));
            self.skip = mask(blocks.map(|d| vorrq_u8(vceqq_u8(d, vdupq_n_u8(b' ')), vceqq_u8(d, vdupq_n_u8(b',')))));
            self.remaining = input.len();
            self.non_digits = mask(non_digits);
            self.separators = mask(separators);
        }
        Some(())
    }
}

#[inline(always)]
pub(super) fn coordinates(bytes: [u8; 16], a: &Layout, b: &Layout, offset: u8, scale: [f32; 2]) -> [f32; 2] {
    // SAFETY: NEON is enabled and each load and store covers exactly the array length.
    unsafe {
        let data = vld1q_u8(bytes.as_ptr());
        let digits = vsubq_u8(data, vdupq_n_u8(b'0'));
        let indices = vcombine_u8(
            vld1_u8(a.indices.as_ptr()),
            vadd_u8(vld1_u8(b.indices.as_ptr()), vdup_n_u8(offset)),
        );
        let packed = vqtbl1q_u8(digits, indices);
        let tens = vld1q_u8([10, 1, 10, 1, 10, 1, 10, 1, 10, 1, 10, 1, 10, 1, 10, 1].as_ptr());
        let pairs = vpaddlq_u8(vmulq_u8(packed, tens));
        let hundreds = vld1q_u16([100, 1, 100, 1, 100, 1, 100, 1].as_ptr());
        let groups = vpaddlq_u16(vmulq_u16(pairs, hundreds));
        let thousands = vld1q_u32([10000, 1, 10000, 1].as_ptr());
        let values = vmulq_u32(groups, thousands);
        let values = vpadd_u32(vget_low_u32(values), vget_high_u32(values));
        let point = vdiv_f32(vcvt_f32_u32(values), vld1_f32(scale.as_ptr()));
        let mut result = [0.; 2];
        vst1_f32(result.as_mut_ptr(), point);
        result
    }
}
