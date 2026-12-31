/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Byte shuffle indices for UTF-8 conversion, case mapping and filtering.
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

// Shuffle the selected words to the front of a 16-byte vector. Latin-1
// uses the same table with the word indices converted to byte indices.
pub(super) static WORDS: [[u8; 16]; 256] = {
    let mut table = [[0xff; 16]; 256];
    let mut mask = 0;
    while mask < 256 {
        let mut lane = 0;
        let mut position = 0;
        while lane < 8 {
            if mask & (1 << lane) != 0 {
                table[mask][position] = lane * 2;
                table[mask][position + 1] = lane * 2 + 1;
                position += 2;
            }
            lane += 1;
        }
        mask += 1;
    }
    table
};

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

/// Shuffle selected code units to the front of each group of eight.
/// Return the number of units written, excluding the padding of the last group.
///
/// # Safety
///
/// T must be u8 or u16. The output must fit the unfiltered input.
/// On x86-64 the caller must check for SSSE3 and POPCNT.
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "ssse3,popcnt"))]
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
pub(super) unsafe fn compact<T: Copy + Eq, const N: usize>(
    blocks: &[[T; N]],
    output: &mut [core::mem::MaybeUninit<T>],
    excluded: T,
) -> usize {
    const { assert!(N == 64 || N == 32) }
    debug_assert!(output.len() >= blocks.len() * N);
    let mut written = 0;
    for block in blocks {
        let mut matches = [0u8; N];
        for (&unit, slot) in block.iter().zip(&mut matches) {
            *slot = 0u8.wrapping_sub(u8::from(unit != excluded));
        }
        let keep = crate::utf16_search::matching_lanes(&matches);
        if keep == 0 {
            continue;
        }
        if keep == u64::MAX >> (64 - N) {
            output[written..written + N].write_copy_of_slice(block);
            written += N;
            continue;
        }
        #[cfg(target_arch = "aarch64")]
        let (start, ends) = {
            use core::arch::aarch64::*;
            // Count all groups in parallel. Multiplying by a byte of ones
            // in each position gives the inclusive sums in the low bytes.
            // Even the largest sum (64) has no carry into the next byte.
            let counts = vcnt_u8(vcreate_u8(keep));
            let counts = vget_lane_u64::<0>(vreinterpret_u64_u8(counts));
            (written, counts.wrapping_mul(0x0101_0101_0101_0101))
        };
        for (i, group) in block.as_chunks::<8>().0.iter().enumerate() {
            let mask = (keep >> (i * 8)) as u8;
            let order = &WORDS[usize::from(mask)];
            // SAFETY: Each input group has eight bytes or eight words. We never
            //         write more units than we have read. The next store overwrites
            //         the padding, so only the selected units remain in the result.
            unsafe {
                let destination = output.as_mut_ptr().add(written);
                #[cfg(target_arch = "aarch64")]
                {
                    use core::arch::aarch64::*;
                    let indices = vld1q_u8(order.as_ptr());
                    if size_of::<T>() == 1 {
                        let bytes = vld1_u8(group.as_ptr().cast());
                        let indices = vshr_n_u8::<1>(vmovn_u16(vreinterpretq_u16_u8(indices)));
                        vst1_u8(destination.cast(), vtbl1_u8(bytes, indices));
                    } else {
                        let words = vld1q_u8(group.as_ptr().cast());
                        vst1q_u8(destination.cast(), vqtbl1q_u8(words, indices));
                    }
                }
                #[cfg(target_arch = "x86_64")]
                {
                    use core::arch::x86_64::*;
                    let indices = _mm_loadu_si128(order.as_ptr().cast());
                    if size_of::<T>() == 1 {
                        let bytes = _mm_loadl_epi64(group.as_ptr().cast());
                        // The high byte of each word is 2 * lane + 1.
                        let indices = _mm_srli_epi16::<9>(indices);
                        let indices = x86::pack_bytes(indices, indices);
                        _mm_storel_epi64(destination.cast(), _mm_shuffle_epi8(bytes, indices));
                    } else {
                        let words = _mm_loadu_si128(group.as_ptr().cast());
                        _mm_storeu_si128(destination.cast(), _mm_shuffle_epi8(words, indices));
                    }
                }
            }
            #[cfg(target_arch = "aarch64")]
            {
                written = start + usize::from((ends >> (8 * i)) as u8);
            }
            #[cfg(target_arch = "x86_64")]
            {
                written += mask.count_ones() as usize;
            }
        }
    }
    written
}
