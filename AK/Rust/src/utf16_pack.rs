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

// Aligned shuffle indices let SSSE3 use a memory operand for PSHUFB.
#[repr(align(16))]
struct PackTable([[u8; 16]; 256]);

pub(super) static TWO: &[[u8; 16]; 256] = &PackTable(pack_table::<false>()).0;
pub(super) static THREE: &[[u8; 16]; 256] = &PackTable(pack_table::<true>()).0;

// Rust 1.98 lowers _mm_packus_epi16 and _mm256_packus_epi16 to a
// min and max on each argument followed by PACKUSWB. The instruction
// itself already saturates signed words to unsigned bytes.
#[cfg(target_arch = "x86_64")]
pub(super) mod x86 {
    use core::arch::x86_64::*;

    #[inline]
    pub(crate) fn pack_bytes(left: __m128i, right: __m128i) -> __m128i {
        if cfg!(target_feature = "avx") {
            // SAFETY: Use the VEX encoding in AVX code.
            return unsafe { pack_bytes_avx(left, right) };
        }
        let mut bytes = left;
        // SAFETY: SSE2 is always present on x86-64.
        unsafe {
            core::arch::asm!(
                "packuswb {bytes}, {right}",
                bytes = inout(xmm_reg) bytes,
                right = in(xmm_reg) right,
                options(pure, nomem, nostack, preserves_flags),
            );
        }
        bytes
    }

    #[inline]
    #[target_feature(enable = "avx")]
    pub(crate) fn pack_bytes_avx(left: __m128i, right: __m128i) -> __m128i {
        let bytes;
        // SAFETY: The caller guarantees AVX.
        unsafe {
            core::arch::asm!(
                "vpackuswb {bytes}, {left}, {right}",
                bytes = lateout(xmm_reg) bytes,
                left = in(xmm_reg) left,
                right = in(xmm_reg) right,
                options(pure, nomem, nostack, preserves_flags),
            );
        }
        bytes
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    pub(crate) fn pack_bytes_avx2(left: __m256i, right: __m256i) -> __m256i {
        let bytes;
        // SAFETY: The caller guarantees AVX2.
        unsafe {
            core::arch::asm!(
                "vpackuswb {bytes}, {left}, {right}",
                bytes = lateout(ymm_reg) bytes,
                left = in(ymm_reg) left,
                right = in(ymm_reg) right,
                options(pure, nomem, nostack, preserves_flags),
            );
        }
        bytes
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
#[inline]
#[target_feature(enable = "neon")]
pub(super) fn mask8(mask: core::arch::aarch64::uint8x8_t) -> u8 {
    use core::arch::aarch64::*;
    // Each true lane is 0xff. The sum places the corresponding bit in the result.
    let bits = vcreate_u8(0x8040_2010_0804_0201);
    vaddv_u8(vand_u8(mask, bits))
}
