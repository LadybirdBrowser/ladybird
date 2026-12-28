/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::utf16::Utf16View;

/// The flags of a regular expression, one bit for each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RegExpFlags(u8);

impl RegExpFlags {
    pub const HAS_INDICES: Self = Self(1 << 0);
    pub const GLOBAL: Self = Self(1 << 1);
    pub const IGNORE_CASE: Self = Self(1 << 2);
    pub const MULTILINE: Self = Self(1 << 3);
    pub const DOT_ALL: Self = Self(1 << 4);
    pub const UNICODE_SETS: Self = Self(1 << 5);
    pub const UNICODE: Self = Self(1 << 6);
    pub const STICKY: Self = Self(1 << 7);

    pub fn has(self, flag: RegExpFlags) -> bool {
        self.0 & flag.0 == flag.0
    }

    pub(crate) fn insert(&mut self, flag: RegExpFlags) {
        self.0 |= flag.0;
    }

    pub fn bits(self) -> u8 {
        self.0
    }

    pub fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    /// The flags of a regular expression literal, whose flag characters the parser has checked.
    pub(crate) fn of_literal(flags: Utf16View<'_>) -> Self {
        let mut flag_bits = Self::default();
        for code_unit in flags.code_units() {
            if let Some(flag) = flag_for_code_unit(code_unit) {
                flag_bits.insert(flag);
            }
        }
        flag_bits
    }
}

/// Each flag with its flag character, in the order get RegExp.prototype.flags lists them.
pub const REGEXP_FLAGS_WITH_CHARACTERS: [(RegExpFlags, u8); 8] = [
    (RegExpFlags::HAS_INDICES, b'd'),
    (RegExpFlags::GLOBAL, b'g'),
    (RegExpFlags::IGNORE_CASE, b'i'),
    (RegExpFlags::MULTILINE, b'm'),
    (RegExpFlags::DOT_ALL, b's'),
    (RegExpFlags::UNICODE, b'u'),
    (RegExpFlags::UNICODE_SETS, b'v'),
    (RegExpFlags::STICKY, b'y'),
];

pub(crate) fn flag_for_code_unit(code_unit: u16) -> Option<RegExpFlags> {
    REGEXP_FLAGS_WITH_CHARACTERS
        .iter()
        .find(|(_, flag_character)| u16::from(*flag_character) == code_unit)
        .map(|(flag, _)| *flag)
}
