/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Drop marked lanes and store the retained bytes contiguously.
// The second 8-byte write can overlap the unused part of the first.
#[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
#[inline(always)]
pub(super) fn compact_block(v: wide::u8x16, mask: u32, dst: &mut [u8]) -> usize {
    use wide::{bytemuck::cast, u8x16};
    static COMPACT: [[u8; 8]; 256] = {
        let mut table = [[0; 8]; 256];
        let mut mask = 0;
        while mask < 256 {
            let mut index = 0;
            let mut lane = 0;
            while lane < 8 {
                if mask & (1 << lane) == 0 {
                    table[mask][index] = lane;
                    index += 1;
                }
                lane += 1;
            }
            mask += 1;
        }
        table
    };
    let low = (mask & 255) as usize;
    let high = (mask >> 8) as usize;
    let indices = u8x16::from_array(cast([COMPACT[low], COMPACT[high].map(|i| i + 8)]));
    let [a, b]: [[u8; 8]; 2] = cast(v.shuffle(indices));
    let mid = 8 - low.count_ones() as usize;
    dst[..8].copy_from_slice(&a);
    dst[mid..mid + 8].copy_from_slice(&b);
    16 - mask.count_ones() as usize
}
