/*
 * Copyright (c) 2021, Max Wipfli <mail@maxwipfli.ch>
 * Copyright (c) 2022, the SerenityOS developers.
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub const fn is_unicode_surrogate(code_point: u32) -> bool {
    matches!(code_point, 0xD800..=0xDFFF)
}

pub const fn is_ascii_digit(code_point: u32) -> bool {
    code_point >= b'0' as u32 && code_point <= b'9' as u32
}

pub fn is_ascii_space(code_point: impl Into<u32>) -> bool {
    matches!(code_point.into(), 0x09..=0x0D | 0x20)
}
