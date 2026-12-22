/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The text of one code point, which the platforms match fallback fonts for.

/// The UTF-16 code units of a code point, which can also be a surrogate.
pub(super) struct CodePointText {
    code_units: [u16; 2],
    length: usize,
}

impl CodePointText {
    pub(super) fn new(code_point: u32) -> Self {
        if code_point < 0x10000 {
            Self {
                code_units: [code_point as u16, 0],
                length: 1,
            }
        } else {
            Self {
                code_units: [
                    0xD800 + ((code_point - 0x10000) >> 10) as u16,
                    0xDC00 + ((code_point - 0x10000) & 0x3FF) as u16,
                ],
                length: 2,
            }
        }
    }

    pub(super) fn code_units(&self) -> &[u16] {
        &self.code_units[..self.length]
    }

    /// The text from a position on, or nothing if the position is past the text.
    #[cfg(any(feature = "direct-write", test))]
    pub(super) fn text_from(&self, position: u32) -> &[u16] {
        self.code_units().get(position as usize..).unwrap_or_default()
    }

    /// The text before a position, or nothing if the position is past the end of the text.
    #[cfg(any(feature = "direct-write", test))]
    pub(super) fn text_before(&self, position: u32) -> &[u16] {
        self.code_units().get(..position as usize).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_point_is_one_or_two_code_units() {
        assert_eq!(CodePointText::new(0x41).code_units(), [0x41]);
        assert_eq!(CodePointText::new(0xD800).code_units(), [0xD800]);
        assert_eq!(CodePointText::new(0xFFFF).code_units(), [0xFFFF]);
        assert_eq!(CodePointText::new(0x10000).code_units(), [0xD800, 0xDC00]);
        assert_eq!(CodePointText::new(0x1F600).code_units(), [0xD83D, 0xDE00]);
        assert_eq!(CodePointText::new(0x10FFFF).code_units(), [0xDBFF, 0xDFFF]);
    }

    #[test]
    fn a_position_splits_the_text() {
        let text = CodePointText::new(0x1F600);
        assert_eq!(text.text_from(0), [0xD83D, 0xDE00]);
        assert_eq!(text.text_from(1), [0xDE00]);
        assert_eq!(text.text_from(2), []);
        assert_eq!(text.text_from(u32::MAX), []);
        assert_eq!(text.text_before(0), []);
        assert_eq!(text.text_before(1), [0xD83D]);
        assert_eq!(text.text_before(2), [0xD83D, 0xDE00]);
        assert_eq!(text.text_before(3), []);
    }
}
