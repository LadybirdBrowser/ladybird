/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! AArch64 UTF-8 output. NEON's table lookup uses the same byte indices as PSHUFB.

use crate::utf16_pack::{THREE, TWO, mask8};
use core::arch::aarch64::*;
use core::mem::MaybeUninit;

#[inline]
#[target_feature(enable = "neon")]
fn surrogate_tags(units: &[u16; 16]) -> uint8x16_t {
    // SAFETY: Each half contains eight code units.
    let (a, b) = unsafe { (vld1q_u16(units.as_ptr()), vld1q_u16(units.as_ptr().add(8))) };
    let high = vuzp2q_u8(vreinterpretq_u8_u16(a), vreinterpretq_u8_u16(b));
    vshrq_n_u8::<2>(high)
}

#[inline]
#[target_feature(enable = "neon")]
pub(super) fn skip_valid_blocks(input: &[u16]) -> &[u16] {
    let mut previous = vdupq_n_u8(0);
    let mut offset = 0;
    for block in input.as_chunks::<64>().0 {
        // A low surrogate must be preceded by a high surrogate, and
        // vice versa. Check four vectors before reducing to a scalar.
        let mut mismatch = vdupq_n_u8(0);
        let mut last = previous;
        for chunk in block.as_chunks::<16>().0 {
            let tags = surrogate_tags(chunk);
            let high = vceqq_u8(tags, vdupq_n_u8(0x36));
            let low = vceqq_u8(tags, vdupq_n_u8(0x37));
            let expected = vextq_u8::<15>(last, high);
            mismatch = vorrq_u8(mismatch, veorq_u8(expected, low));
            last = high;
        }
        if vmaxvq_u8(mismatch) != 0 {
            break;
        }
        previous = last;
        offset += block.len();
    }
    // Include a high surrogate whose following unit is still unchecked.
    let pending = vgetq_lane_u8::<15>(previous) != 0;
    &input[offset - usize::from(pending)..]
}

/// Replace each unpaired surrogate in an input of at least two blocks.
#[inline]
#[target_feature(enable = "neon")]
pub(super) fn repair(units: &[u16], dest: &mut [MaybeUninit<u16>]) {
    let (blocks, _) = units.as_chunks::<16>();
    let (output, _) = dest[..units.len()].as_chunks_mut::<16>();
    let load = |block: &[u16; 16]| {
        // SAFETY: Each block contains 32 bytes. Separate the high
        //         and low bytes to use one mask for all 16 units.
        let bytes = unsafe { vld2q_u8(block.as_ptr().cast()) };
        let tags = vshrq_n_u8::<2>(bytes.1);
        let high = vceqq_u8(tags, vdupq_n_u8(0x36));
        let low = vceqq_u8(tags, vdupq_n_u8(0x37));
        (bytes, high, low)
    };
    let mut previous_pairs = vdupq_n_u8(0);
    let mut current = load(&blocks[0]);
    for (next, output) in blocks[1..].iter().zip(output) {
        let (bytes, high, low) = current;
        current = load(next);
        // Mark the leading unit of each pair, then its trailing unit.
        // Both shifts can cross a block boundary.
        let pairs = vandq_u8(high, vextq_u8::<1>(low, current.2));
        let paired = vorrq_u8(pairs, vextq_u8::<15>(previous_pairs, pairs));
        let unpaired = vbicq_u8(vorrq_u8(low, high), paired);
        previous_pairs = pairs;

        let lower = vbslq_u8(unpaired, vdupq_n_u8(0xfd), bytes.0);
        let upper = vorrq_u8(unpaired, bytes.1);
        // SAFETY: Each output block has room for 16 interleaved byte pairs.
        unsafe { vst2q_u8(output.as_mut_ptr().cast(), uint8x16x2_t(lower, upper)) };
    }

    // Include a high surrogate just before the tail so a pair that
    // crosses into the tail stays intact.
    let end = (blocks.len() - 1) * 16;
    let start = end - usize::from(crate::unicode_utils::is_utf16_high_surrogate(units[end - 1]));
    super::scan::portable_repair(&units[start..], &mut dest[start..]);
}

#[inline]
#[target_feature(enable = "neon")]
pub(super) fn count_surrogate_pairs(input: &[u16]) -> usize {
    let (blocks, tail) = input.as_chunks::<16>();
    let masks = |block, previous| {
        let tags = surrogate_tags(block);
        let high = vceqq_u8(tags, vdupq_n_u8(0x36));
        let low = vceqq_u8(tags, vdupq_n_u8(0x37));
        (high, vandq_u8(vextq_u8::<15>(previous, high), low))
    };
    let zero = vdupq_n_u8(0);
    let mut previous = zero;
    let mut count = 0;
    // Keep counts in byte lanes until the next increment could wrap.
    for batch in blocks.chunks(u8::MAX as usize) {
        let mut partial = zero;
        for block in batch {
            let (high, pairs) = masks(block, previous);
            previous = high;
            partial = vsubq_u8(partial, pairs);
        }
        count += usize::from(vaddlvq_u8(partial));
    }
    if !tail.is_empty() {
        // Count only pairs whose low surrogate is in the new lanes.
        let (_, pairs) = masks(input.last_chunk().unwrap(), previous);
        let mask = u32::from(mask8(vget_low_u8(pairs))) | (u32::from(mask8(vget_high_u8(pairs))) << 8);
        count += (mask >> (16 - tail.len())).count_ones() as usize;
    }
    count
}

#[inline]
#[target_feature(enable = "neon")]
pub(super) fn surrogate_masks(units: &[u16; 16]) -> (u32, u32) {
    let tags = surrogate_tags(units);
    let compare = |tag| {
        let mask = vceqq_u8(tags, vdupq_n_u8(tag));
        u32::from(mask8(vget_low_u8(mask))) | (u32::from(mask8(vget_high_u8(mask))) << 8)
    };
    (compare(0x36), compare(0x37))
}

#[inline]
#[target_feature(enable = "neon")]
fn pack<const WIDE: bool>(data: uint16x8_t, mask: u8) -> (uint8x16_t, usize) {
    let order = if WIDE { &THREE } else { &TWO };
    // SAFETY: Every table entry contains 16 shuffle indices.
    let indices = unsafe { vld1q_u8(order[usize::from(mask)].as_ptr()) };
    let bytes = vqtbl1q_u8(vreinterpretq_u8_u16(data), indices);
    (bytes, (if WIDE { 4 } else { 8 }) + mask.count_ones() as usize)
}

#[inline]
#[target_feature(enable = "neon")]
fn two(units: uint16x8_t, non_ascii: uint16x8_t) -> (uint8x16_t, usize) {
    let first = vshrq_n_u16::<6>(units);
    let last = vshlq_n_u16::<8>(units);
    let bits = vandq_u16(vorrq_u16(first, last), vdupq_n_u16(0x3f1f));
    let payload = vorrq_u16(bits, vdupq_n_u16(0x80c0));
    pack::<false>(vbslq_u16(non_ascii, payload, units), mask8(vmovn_u16(non_ascii)))
}

#[inline]
#[target_feature(enable = "neon")]
unsafe fn store(dst: *mut u8, data: uint8x16_t, count: usize, remaining: usize) {
    // SAFETY: Each remaining unit produces at least one byte. A full
    // store can overlap later stores so long as it stays in the output.
    unsafe {
        if remaining >= 16 {
            vst1q_u8(dst, data);
        } else {
            dst.copy_from_nonoverlapping((&raw const data).cast(), count);
        }
    }
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn latin1(mut bytes: &[u8], output: &mut [MaybeUninit<u8>]) -> usize {
    let mut length = 0;
    while let Some(block) = bytes.first_chunk::<8>() {
        // SAFETY: The block has eight readable bytes.
        let input = unsafe { vld1_u8(block.as_ptr()) };
        // SAFETY: The caller guarantees space for this block and the remaining input.
        unsafe {
            let dst = output.as_mut_ptr().add(length).cast();
            if vmaxv_u8(input) < 128 {
                vst1_u8(dst, input);
                length += 8;
            } else {
                let units = vmovl_u8(input);
                let (data, count) = two(units, vcgeq_u16(units, vdupq_n_u16(0x80)));
                store(dst, data, count, bytes.len());
                length += count;
            }
        }
        bytes = &bytes[8..];
    }
    length + super::encode_latin1_scalar(bytes, &mut output[length..])
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn encode(units: &[u16], output: &mut [MaybeUninit<u8>]) -> usize {
    let mut previous = vdupq_n_u16(0);
    let mut written = 0;
    let (blocks, tail) = units.as_chunks::<8>();
    for (i, block) in blocks.iter().enumerate() {
        let remaining = units.len() - 8 * i;
        // SAFETY: The block contains eight units. The caller guarantees
        // space for the encoding of these and all following units.
        let input = unsafe { vld1q_u16(block.as_ptr()) };
        let dst = unsafe { output.as_mut_ptr().add(written).cast::<u8>() };
        let before = vextq_u16::<7>(previous, input);
        previous = input;
        let max = vmaxvq_u16(input);
        if max < 0x80 {
            // SAFETY: Each lane contributes exactly one byte.
            unsafe { vst1_u8(dst, vmovn_u16(input)) };
            written += 8;
            continue;
        }
        let non_ascii = vcgeq_u16(input, vdupq_n_u16(0x80));
        if max < 0x800 {
            let (bytes, n) = two(input, non_ascii);
            // SAFETY: n is the UTF-8 length of the block.
            unsafe { store(dst, bytes, n, remaining) };
            written += n;
            continue;
        }

        let surrogate = vceqq_u16(vshrq_n_u16::<11>(input), vdupq_n_u16(0x1b));
        let three = vbicq_u16(vcgeq_u16(input, vdupq_n_u16(0x800)), surrogate);
        let prefix = vorrq_u16(vshrq_n_u16::<12>(input), vdupq_n_u16(0xe0));
        let first = vandq_u16(vshrq_n_u16::<6>(input), vdupq_n_u16(0x3f));
        let last = vandq_u16(vshlq_n_u16::<8>(input), vdupq_n_u16(0x3f00));
        let base = vbslq_u16(three, vdupq_n_u16(0x8080), vdupq_n_u16(0x80c0));
        let mut payload = vorrq_u16(base, vorrq_u16(first, last));
        if vminvq_u16(three) != 0 {
            let bytes = uint8x8x3_t(vmovn_u16(prefix), vmovn_u16(payload), vshrn_n_u16::<8>(payload));
            // SAFETY: All eight units contribute three bytes apiece.
            unsafe { vst3_u8(dst, bytes) };
            written += 24;
            continue;
        }
        payload = vbslq_u16(non_ascii, payload, input);
        if vmaxvq_u16(surrogate) != 0 {
            // A high surrogate contributes the first two bytes. A low
            // surrogate also needs two bits from the preceding code unit.
            let low = vceqq_u16(vshrq_n_u16::<10>(input), vdupq_n_u16(0x37));
            let top = vaddq_u16(input, vdupq_n_u16(64));
            let fields = vorrq_u16(vshrq_n_u16::<8>(top), vshlq_n_u16::<6>(top));
            let head = vorrq_u16(vandq_u16(fields, vdupq_n_u16(0x3f07)), vdupq_n_u16(0x80f0));
            let tail = vbslq_u16(
                vdupq_n_u16(0x70),
                vshlq_n_u16::<4>(vandq_u16(before, vdupq_n_u16(3))),
                payload,
            );
            payload = vbslq_u16(surrogate, vbslq_u16(low, tail, head), payload);
        }
        let masks = vreinterpretq_u8_u16(vbslq_u16(vdupq_n_u16(0xff), non_ascii, three));
        let (left, a) = pack::<true>(vzip1q_u16(payload, prefix), mask8(vget_low_u8(masks)));
        let (right, b) = pack::<true>(vzip2q_u16(payload, prefix), mask8(vget_high_u8(masks)));
        // SAFETY: Each half contains four units, with a and b bytes respectively.
        unsafe {
            store(dst, left, a, remaining);
            store(dst.add(a), right, b, remaining - 4);
        }
        written += a + b;
    }
    written + super::encode_scalar(units, units.len() - tail.len(), &mut output[written..])
}
