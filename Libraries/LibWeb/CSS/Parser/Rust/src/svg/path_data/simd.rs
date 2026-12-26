/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::Unit;
#[cfg(target_arch = "aarch64")]
mod arm;
#[cfg(target_arch = "x86_64")]
mod x86;

#[derive(Clone, Copy)]
struct Layout {
    indices: [u8; 8],
    scale: f32,
}

// A layout key has one bit per non-digit, ending with a set bit for the delimiter.
// For "12.34," the key is 0b100100. Gather the digits right-aligned, using out-of-range
// indices for zero padding. A zero scale rejects empty numbers, trailing dots and multiple dots.
static LAYOUTS: [Layout; 256] = {
    let mut layouts = [Layout {
        indices: [128; 8],
        scale: 0.,
    }; 256];
    let mut mask = 1usize;
    while mask < 256 {
        let length = mask.ilog2() as usize;
        let mut i = length;
        let mut digits = 0;
        let mut scale = 1.;
        while i > 0 {
            i -= 1;
            if mask & (1 << i) == 0 {
                digits += 1;
                layouts[mask].indices[8 - digits] = i as u8;
            } else if digits == 0 {
                break;
            } else {
                scale = [1., 10., 100., 1000., 1e4, 1e5, 1e6, 1e7][digits];
            }
        }
        if digits > 0 && mask.count_ones() <= 2 {
            layouts[mask].scale = scale;
        }
        mask += 1;
    }
    layouts
};

// Reuse a 64-unit classification until fewer than 17 classified units remain.
// Each bit describes the corresponding code unit starting at the last refill.
#[derive(Default)]
pub(super) struct Masks {
    remaining: usize,
    non_digits: u64,
    separators: u64,
    skip: u64,
}

#[inline(always)]
pub(super) fn pair<T: Unit>(input: &[T], masks: &mut Masks) -> Option<([f32; 2], usize)> {
    #[cfg(target_arch = "x86_64")]
    if !is_x86_feature_detected!("ssse3") {
        return None;
    }
    let block = input.first_chunk::<18>()?;
    if masks.remaining.wrapping_sub(input.len()) > 47 {
        masks.refill(input)?;
    }
    let offset = masks.remaining - input.len();
    // Clear the optional leading sign, then locate the first two delimiters.
    // The pair must fit into 16 bytes after the sign, each number in seven.
    let separators = masks.separators >> offset;
    let start = (separators & 1) as usize;
    let negative = block[0].ascii() == b'-';
    let separators = separators & !1;
    let rest = separators & separators.wrapping_sub(1);
    let x = separators.trailing_zeros() as usize;
    let y = rest.trailing_zeros() as usize;
    if x >= 8 + start || y >= 17 || y - x > 8 || start != usize::from(negative) {
        return None;
    }
    let separator = block[x].ascii();
    let end = block[y].ascii();
    if !matches!(separator, b' ' | b',' | b'-' | b'+') || matches!(end, b'e' | b'E') {
        return None;
    }
    // Consume a single space or comma. Leave more complex separators to the scalar code.
    let consumed = y + ((masks.skip >> (offset + y)) & 1) as usize;
    if block[consumed].ascii() <= b',' {
        return None;
    }
    let non_digits = masks.non_digits >> offset;
    // m ^ (m - 1) selects everything through the first set bit, inclusive.
    let a = &LAYOUTS[(((separators ^ (separators - 1)) & non_digits) >> start) as u8 as usize];
    let b = &LAYOUTS[(((rest ^ (rest - 1)) & non_digits) >> (x + 1)) as u8 as usize];
    if a.scale == 0. || b.scale == 0. {
        return None;
    }
    let bytes = T::block(block[start..].first_chunk::<16>()?);
    let scale = [
        if negative { -a.scale } else { a.scale },
        if separator == b'-' { -b.scale } else { b.scale },
    ];
    let offset = (x + 1 - start) as u8;
    #[cfg(target_arch = "aarch64")]
    let point = arm::coordinates(bytes, a, b, offset, scale);
    #[cfg(target_arch = "x86_64")]
    // SAFETY: We checked for SSSE3 at entry.
    let point = unsafe { x86::coordinates(bytes, a, b, offset, scale) };
    Some((point, consumed))
}
