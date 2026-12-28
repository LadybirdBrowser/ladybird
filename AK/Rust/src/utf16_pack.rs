/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Byte shuffle indices shared by the UTF-8 encoders and Latin-1 case mapping.
//
// Two-byte lanes store [first, last?]. In the four-byte lanes used for
// wider text, the optional three-byte prefix is in slot 2 so that the
// payload can be computed the same way for both widths. An unselected
// slot gets index 0xff, which produces zero on both PSHUFB and TBL.
const fn pack_table<const WIDE: bool>() -> [[u8; 16]; 256] {
    let mut table = [[0xff; 16]; 256];
    let mut mask = 0;
    while mask < 256 {
        let mut i = 0;
        let mut n = 0;
        while i < 8 {
            if WIDE && mask & (2 << i) != 0 {
                table[mask][n] = i * 2 + 2;
                n += 1;
            }
            table[mask][n] = i * 2;
            n += 1;
            if mask & (1 << i) != 0 {
                table[mask][n] = i * 2 + 1;
                n += 1;
            }
            i += if WIDE { 2 } else { 1 };
        }
        mask += 1;
    }
    table
}

pub(super) static TWO: [[u8; 16]; 256] = pack_table::<false>();
pub(super) static THREE: [[u8; 16]; 256] = pack_table::<true>();

#[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
#[inline]
#[target_feature(enable = "neon")]
pub(super) fn mask8(mask: core::arch::aarch64::uint8x8_t) -> u8 {
    use core::arch::aarch64::*;
    // Each true lane is 0xff. The sum places the corresponding bit in the result.
    let bits = vcreate_u8(0x8040_2010_0804_0201);
    vaddv_u8(vand_u8(mask, bits))
}
