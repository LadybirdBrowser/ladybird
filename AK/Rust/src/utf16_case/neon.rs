/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{MICRO_SIGN, SHARP_S, Y_WITH_DIAERESIS};
use crate::utf16_pack::{TWO, mask8};
use core::arch::aarch64::*;

#[inline]
#[target_feature(enable = "neon")]
fn map_latin1_block<const UPPER: bool>(bytes: uint8x16_t) -> uint8x16_t {
    let in_range = |start, len| vcltq_u8(vsubq_u8(bytes, vdupq_n_u8(start)), vdupq_n_u8(len));
    let shift = if UPPER { 0x20 } else { 0 };
    let ascii = in_range(b'A' + shift, 26);
    let latin1 = in_range(0xc0 + shift, 31);
    let gap = vceqq_u8(bytes, vdupq_n_u8(0xd7 + shift));
    let change = vorrq_u8(ascii, vbicq_u8(latin1, gap));
    veorq_u8(bytes, vandq_u8(change, vdupq_n_u8(0x20)))
}

#[inline]
#[target_feature(enable = "neon")]
pub(super) fn map_short<const UPPER: bool>(raw: usize) -> Option<usize> {
    let bytes = vcreate_u8(raw as u64);
    if UPPER {
        let extended = vceq_u8(vorr_u8(bytes, vdup_n_u8(0x20)), vdup_n_u8(0xff));
        let micro = vceq_u8(bytes, vdup_n_u8(MICRO_SIGN));
        if vmaxv_u8(vorr_u8(extended, micro)) != 0 {
            return None;
        }
    }
    let mapped = map_latin1_block::<UPPER>(vcombine_u8(bytes, vdup_n_u8(0)));
    Some(vgetq_lane_u64::<0>(vreinterpretq_u64_u8(mapped)) as usize)
}

#[inline]
#[target_feature(enable = "neon")]
pub(super) fn uppercase_block<const WIDE: bool>(block: &[u8; 16]) -> ([uint8x16_t; 2], usize, usize) {
    // SAFETY: The unaligned load spans exactly one block.
    let input = unsafe { vld1q_u8(block.as_ptr()) };
    let sharp = vceqq_u8(input, vdupq_n_u8(SHARP_S));
    let mut mapped = map_latin1_block::<true>(input);
    let (consumed, produced) = if vmaxvq_u8(sharp) == 0 {
        (16, 16)
    } else {
        let mask = mask8(vget_low_u8(sharp));
        let letters = vbslq_u8(sharp, vdupq_n_u8(b'S'), mapped);
        let pairs = vzip1q_u8(letters, letters);
        // SAFETY: Each set of shuffle indices contains 16 bytes.
        let order = unsafe { vld1q_u8(TWO[usize::from(mask)].as_ptr()) };
        mapped = vqtbl1q_u8(pairs, order);
        (8, 8 + mask.count_ones() as usize)
    };
    let pair = if WIDE {
        let micro = vceqq_u8(mapped, vdupq_n_u8(MICRO_SIGN));
        let diaeresis = vceqq_u8(mapped, vdupq_n_u8(Y_WITH_DIAERESIS));
        // Interleave the bytes of U+039C and U+0178 with the other mapped letters.
        let low = vbslq_u8(micro, vdupq_n_u8(0x9c), mapped);
        let low = vbslq_u8(diaeresis, vdupq_n_u8(0x78), low);
        let high = vorrq_u8(vandq_u8(micro, vdupq_n_u8(3)), vandq_u8(diaeresis, vdupq_n_u8(1)));
        [vzip1q_u8(low, high), vzip2q_u8(low, high)]
    } else {
        [mapped, vdupq_n_u8(0)]
    };
    (pair, consumed, produced)
}
