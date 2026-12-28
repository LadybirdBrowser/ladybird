/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Decode UTF-8 by keeping the last byte for each UTF-16 code unit.

use super::super::neon::mask8;
use super::{PACK, Shape, UNITS_PER_BYTE};
use core::arch::aarch64::*;
use core::mem::MaybeUninit;

#[target_feature(enable = "neon")]
pub(super) fn analyze(text: &[u8]) -> Shape {
    let (blocks, tail) = text.as_chunks::<16>();
    let mut length = 0;
    let mut maximum = vdupq_n_u8(0);
    let mut widths = vdupq_n_u8(0);
    // SAFETY: There are 16 entries, one for each high nibble.
    let table = unsafe { vld1q_u8(UNITS_PER_BYTE.as_ptr()) };
    let mut classify = |bytes| {
        let lanes = vqtbl1q_u8(table, vshrq_n_u8::<4>(bytes));
        maximum = vmaxq_u8(maximum, bytes);
        widths = vorrq_u8(widths, lanes);
        lanes
    };
    // A u16 lane accumulates at most 2 * 2 * 8192 units.
    for group in blocks.chunks(8192) {
        let mut lengths = vdupq_n_u16(0);
        for block in group {
            // SAFETY: Each block contains 16 bytes.
            lengths = vpadalq_u8(lengths, classify(unsafe { vld1q_u8(block.as_ptr()) }));
        }
        length += vaddlvq_u16(lengths) as usize;
    }
    if !tail.is_empty() {
        let mut block = [0x80; 16];
        block[..tail.len()].copy_from_slice(tail);
        // SAFETY: Mask padding as continuations so it contributes zero.
        length += vaddvq_u8(classify(unsafe { vld1q_u8(block.as_ptr()) })) as usize;
    }
    let max = vmaxvq_u8(maximum);
    let all_pairs = vmaxvq_u8(vandq_u8(widths, vdupq_n_u8(1))) == 0;
    Shape::new(text.len(), length, all_pairs, |limit| max > limit)
}

#[inline]
#[target_feature(enable = "neon")]
fn visit(text: &[u8], mut consume: impl FnMut(uint8x16_t, uint8x16_t, usize, usize)) {
    let (blocks, tail) = text.as_chunks::<16>();
    let mut previous = vdupq_n_u8(0);
    for (i, block) in blocks.iter().enumerate() {
        // SAFETY: Each block contains 16 bytes.
        let bytes = unsafe { vld1q_u8(block.as_ptr()) };
        consume(bytes, previous, 16, text.len() - 16 * (i + 1));
        previous = bytes;
    }
    if !tail.is_empty() {
        let mut block = [0; 16];
        block[..tail.len()].copy_from_slice(tail);
        // SAFETY: The buffer is one full vector wide.
        consume(unsafe { vld1q_u8(block.as_ptr()) }, previous, tail.len(), 0);
    }
}

#[target_feature(enable = "neon")]
pub(super) fn validate<const ALLOW_SURROGATES: bool>(input: &[u8]) -> bool {
    let tables = const { super::checked::block::pair_tables(ALLOW_SURROGATES) };
    // SAFETY: Each row of the classifier has exactly 16 entries.
    let table = |i: usize| unsafe { vld1q_u8(tables[i].as_ptr()) };
    let mut invalid = vdupq_n_u8(0);
    visit(input, |bytes, previous, _, _| {
        let one = vextq_u8::<15>(previous, bytes);
        let two = vextq_u8::<14>(previous, bytes);
        let three = vextq_u8::<13>(previous, bytes);
        let a = vqtbl1q_u8(table(0), vshrq_n_u8::<4>(one));
        let b = vqtbl1q_u8(table(1), vandq_u8(one, vdupq_n_u8(15)));
        let c = vqtbl1q_u8(table(2), vshrq_n_u8::<4>(bytes));
        let conditions = vandq_u8(vandq_u8(a, b), c);
        let from_three = vqsubq_u8(two, vdupq_n_u8(0x60));
        let from_four = vqsubq_u8(three, vdupq_n_u8(0x70));
        let pair = vandq_u8(vorrq_u8(from_three, from_four), vdupq_n_u8(128));
        invalid = vorrq_u8(invalid, veorq_u8(conditions, pair));
    });
    vmaxvq_u8(invalid) == 0 && super::checked::block::complete::<16>(input)
}

#[inline]
#[target_feature(enable = "neon")]
fn order(mask: u8) -> uint8x16_t {
    // SAFETY: Each table entry has 16 indices.
    unsafe { vld1q_u8(PACK[usize::from(mask)].as_ptr()) }
}

#[target_feature(enable = "neon")]
pub(super) fn decode_latin1(text: &[u8], output: &mut [MaybeUninit<u8>]) -> usize {
    let mut written = 0;
    visit(text, |bytes, previous, byte_count, remaining| {
        if byte_count == 16 && vmaxvq_u8(bytes) < 128 {
            // SAFETY: All 16 lanes are initialized bytes.
            output[written..written + 16]
                .write_copy_of_slice(&unsafe { core::mem::transmute::<uint8x16_t, [u8; 16]>(bytes) });
            written += 16;
            return;
        }
        let back_one = vextq_u8::<15>(previous, bytes);
        let plus = vandq_u8(vceqq_u8(back_one, vdupq_n_u8(0xc3)), vdupq_n_u8(0x40));
        let decoded = vaddq_u8(bytes, plus);
        let keep = vcltq_u8(bytes, vdupq_n_u8(0xc0));
        let bits = (u16::from(mask8(vget_high_u8(keep))) << 8 | u16::from(mask8(vget_low_u8(keep))))
            & (u16::MAX >> (16 - byte_count));
        let mut store = |mask: u8, offset| {
            let indices = vshr_n_u8::<1>(vmovn_u16(vreinterpretq_u16_u8(order(mask))));
            let data = vqtbl1_u8(decoded, vadd_u8(indices, vdup_n_u8(offset)));
            let count = mask.count_ones() as usize;
            // SAFETY: Each vector lane is an initialized byte.
            let block = unsafe { core::mem::transmute::<uint8x8_t, [u8; 8]>(data) };
            let length = if remaining >= 8 { 8 } else { count };
            output[written..written + length].write_copy_of_slice(&block[..length]);
            written += count;
        };
        store(bits as u8, 0);
        if byte_count > 8 {
            store((bits >> 8) as u8, 8);
        }
    });
    written
}

#[target_feature(enable = "neon")]
pub(super) fn decode_utf16(text: &[u8], output: &mut [MaybeUninit<u16>]) -> usize {
    let mut written = 0;
    visit(text, |bytes, previous, byte_count, remaining| {
        if byte_count == 16 && vmaxvq_u8(bytes) < 128 {
            let first = vmovl_u8(vget_low_u8(bytes));
            let second = vmovl_high_u8(bytes);
            // SAFETY: Each widened vector contains eight initialized units.
            output[written..written + 8]
                .write_copy_of_slice(&unsafe { core::mem::transmute::<uint16x8_t, [u16; 8]>(first) });
            output[written + 8..written + 16]
                .write_copy_of_slice(&unsafe { core::mem::transmute::<uint16x8_t, [u16; 8]>(second) });
            written += 16;
            return;
        }
        let back_one = vextq_u8::<15>(previous, bytes);
        let back_two = vextq_u8::<14>(previous, bytes);
        let back_three = vextq_u8::<13>(previous, bytes);
        let non_ascii = vcgeq_u8(bytes, vdupq_n_u8(0x80));
        let keep = vandq_u8(vcltq_u8(bytes, vdupq_n_u8(0xc0)), vcltq_u8(back_one, vdupq_n_u8(0xe0)));
        let bits = (u16::from(mask8(vget_high_u8(keep))) << 8 | u16::from(mask8(vget_low_u8(keep))))
            & (u16::MAX >> (16 - byte_count));
        let mut low_byte = vbslq_u8(vdupq_n_u8(0x3f), bytes, vshlq_n_u8::<6>(back_one));
        low_byte = vbslq_u8(non_ascii, low_byte, bytes);
        let first = vandq_u8(vshrq_n_u8::<2>(back_one), vdupq_n_u8(0xf));
        let extra = vandq_u8(vcgeq_u8(back_two, vdupq_n_u8(0xe0)), vshlq_n_u8::<4>(back_two));
        let mut high_byte = vorrq_u8(first, extra);
        let high_surrogate = vcgeq_u8(back_two, vdupq_n_u8(0xf0));
        let low_surrogate = vcgeq_u8(back_three, vdupq_n_u8(0xf0));
        if vmaxvq_u8(vorrq_u8(high_surrogate, low_surrogate)) != 0 {
            high_byte = vorrq_u8(high_byte, vandq_u8(low_surrogate, vdupq_n_u8(0xdc)));
            let surrogate_low_byte = vbslq_u8(vdupq_n_u8(3), vshrq_n_u8::<4>(bytes), vshlq_n_u8::<2>(back_one));
            low_byte = vbslq_u8(high_surrogate, vaddq_u8(surrogate_low_byte, vdupq_n_u8(0xc0)), low_byte);
            let bias = vcgeq_u8(back_one, vdupq_n_u8(0x90));
            high_byte = vbslq_u8(
                high_surrogate,
                vsubq_u8(vsubq_u8(back_two, bias), vdupq_n_u8(0xf0 - 0xd7)),
                high_byte,
            );
        }
        high_byte = vandq_u8(high_byte, non_ascii);
        let mut compact = |data, mask: u8| {
            let vector = vqtbl1q_u8(data, order(mask));
            // SAFETY: Each adjacent pair of bytes represents one
            // little-endian u16, including initialized padding lanes.
            let block = unsafe { core::mem::transmute::<uint8x16_t, [u16; 8]>(vector) };
            let count = mask.count_ones() as usize;
            let length = if remaining >= 24 { 8 } else { count };
            output[written..written + length].write_copy_of_slice(&block[..length]);
            written += count;
        };
        compact(vzip1q_u8(low_byte, high_byte), bits as u8);
        if byte_count > 8 {
            compact(vzip2q_u8(low_byte, high_byte), (bits >> 8) as u8);
        }
    });
    written
}
