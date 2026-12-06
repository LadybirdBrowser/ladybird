/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! UTF-16 surrogates and code points.

pub const HIGH_SURROGATE_MIN: u16 = 0xD800;
pub const HIGH_SURROGATE_MAX: u16 = 0xDBFF;
pub const LOW_SURROGATE_MIN: u16 = 0xDC00;
pub const LOW_SURROGATE_MAX: u16 = 0xDFFF;
pub const FIRST_SUPPLEMENTARY_PLANE_CODE_POINT: u32 = 0x10000;

#[inline]
pub const fn is_utf16_high_surrogate(code_unit: u16) -> bool {
    code_unit >= HIGH_SURROGATE_MIN && code_unit <= HIGH_SURROGATE_MAX
}

#[inline]
pub const fn is_utf16_low_surrogate(code_unit: u16) -> bool {
    code_unit >= LOW_SURROGATE_MIN && code_unit <= LOW_SURROGATE_MAX
}

#[inline]
pub const fn decode_utf16_surrogate_pair(high_surrogate: u16, low_surrogate: u16) -> u32 {
    debug_assert!(is_utf16_high_surrogate(high_surrogate));
    debug_assert!(is_utf16_low_surrogate(low_surrogate));
    (((high_surrogate - HIGH_SURROGATE_MIN) as u32) << 10)
        + (low_surrogate - LOW_SURROGATE_MIN) as u32
        + FIRST_SUPPLEMENTARY_PLANE_CODE_POINT
}

/// The surrogate pair that encodes `code_point`, which must be above the Basic Multilingual Plane.
#[inline]
pub const fn encode_utf16_surrogate_pair(code_point: u32) -> (u16, u16) {
    debug_assert!(code_point >= FIRST_SUPPLEMENTARY_PLANE_CODE_POINT && code_point <= 0x10FFFF);
    let offset = code_point - FIRST_SUPPLEMENTARY_PLANE_CODE_POINT;
    (
        HIGH_SURROGATE_MIN | (offset >> 10) as u16,
        LOW_SURROGATE_MIN | (offset & 0x3FF) as u16,
    )
}

/// Appends the UTF-16 code units of `code_point`, where a surrogate code point is a code unit of its own.
#[inline]
pub fn code_point_to_utf16(code_point: u32, mut append: impl FnMut(u16)) {
    assert!(code_point <= 0x10FFFF);
    if code_point < FIRST_SUPPLEMENTARY_PLANE_CODE_POINT {
        append(code_point as u16);
        return;
    }
    let (high_surrogate, low_surrogate) = encode_utf16_surrogate_pair(code_point);
    append(high_surrogate);
    append(low_surrogate);
}

#[inline]
pub const fn code_unit_length_for_code_point(code_point: u32) -> usize {
    if code_point < FIRST_SUPPLEMENTARY_PLANE_CODE_POINT {
        1
    } else {
        2
    }
}

/// The code point at `index`, where a surrogate that is not the start of a pair stands for itself.
#[inline]
pub fn code_point_at(code_units: &[u16], index: usize) -> u32 {
    let code_unit = code_units[index];
    if is_utf16_high_surrogate(code_unit)
        && let Some(&next_code_unit) = code_units.get(index + 1)
        && is_utf16_low_surrogate(next_code_unit)
    {
        return decode_utf16_surrogate_pair(code_unit, next_code_unit);
    }
    u32::from(code_unit)
}

/// Steps `index` back over one code point and returns it.
#[inline]
pub fn previous_code_point_at(code_units: &[u16], index: &mut usize) -> u32 {
    assert!(*index > 0 && *index <= code_units.len());
    *index -= 1;
    if *index > 0 && is_utf16_low_surrogate(code_units[*index]) && is_utf16_high_surrogate(code_units[*index - 1]) {
        *index -= 1;
    }
    code_point_at(code_units, *index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_surrogate_pairs() {
        assert_eq!(decode_utf16_surrogate_pair(0xD800, 0xDC00), 0x10000);
        assert_eq!(decode_utf16_surrogate_pair(0xD83D, 0xDE00), 0x1F600);
        assert_eq!(decode_utf16_surrogate_pair(0xDBFF, 0xDFFF), 0x10FFFF);
    }

    #[test]
    fn encodes_code_points() {
        let encode = |code_point| {
            let mut code_units = Vec::new();
            code_point_to_utf16(code_point, |code_unit| code_units.push(code_unit));
            code_units
        };
        assert_eq!(encode(0x61), [0x61]);
        assert_eq!(encode(0xD800), [0xD800]);
        assert_eq!(encode(0x10000), [0xD800, 0xDC00]);
        assert_eq!(encode(0x1F600), [0xD83D, 0xDE00]);
        assert_eq!(encode(0x10FFFF), [0xDBFF, 0xDFFF]);
    }

    #[test]
    fn code_point_at_leaves_lone_surrogates_alone() {
        let text = [0x61, 0xD83D, 0xDE00, 0xDE00, 0xD83D, 0x62, 0xD83D];
        assert_eq!(code_point_at(&text, 0), 0x61);
        assert_eq!(code_point_at(&text, 1), 0x1F600);
        assert_eq!(code_point_at(&text, 2), 0xDE00);
        assert_eq!(code_point_at(&text, 3), 0xDE00);
        assert_eq!(code_point_at(&text, 4), 0xD83D);
        assert_eq!(code_point_at(&text, 6), 0xD83D);
    }

    #[test]
    fn previous_code_point_at_steps_over_pairs() {
        let text = [0x61, 0xD83D, 0xDE00, 0xDE00];
        let mut index = text.len();
        assert_eq!(previous_code_point_at(&text, &mut index), 0xDE00);
        assert_eq!(index, 3);
        assert_eq!(previous_code_point_at(&text, &mut index), 0x1F600);
        assert_eq!(index, 1);
        assert_eq!(previous_code_point_at(&text, &mut index), 0x61);
        assert_eq!(index, 0);
    }
}
