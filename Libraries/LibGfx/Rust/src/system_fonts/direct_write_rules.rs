/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What DirectWrite is asked for: a style in its terms, and the fonts of Windows for the generic families.

use crate::face::FfiFaceStyle;
use ak::Utf16FlyString;
use std::borrow::Cow;

/// The values of `DWRITE_FONT_STYLE`.
const STYLE_NORMAL: i32 = 0;
const STYLE_OBLIQUE: i32 = 1;
const STYLE_ITALIC: i32 = 2;

/// A style as the values of `DWRITE_FONT_WEIGHT`, `DWRITE_FONT_STRETCH` and `DWRITE_FONT_STYLE`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct DirectWriteStyle {
    pub(super) weight: i32,
    pub(super) stretch: i32,
    pub(super) style: i32,
}

/// DirectWrite uses the CSS weights and the width classes of the OS/2 table.
impl From<FfiFaceStyle> for DirectWriteStyle {
    fn from(style: FfiFaceStyle) -> Self {
        Self {
            weight: style.weight.clamp(1, 999).into(),
            stretch: style.width.clamp(1, 9).into(),
            style: match style.slope {
                1 => STYLE_ITALIC,
                2 => STYLE_OBLIQUE,
                _ => STYLE_NORMAL,
            },
        }
    }
}

/// The code units of a string, ending with a null character.
pub(super) fn null_terminated(string: &[u16]) -> Vec<u16> {
    [string, &[0]].concat()
}

/// The family for a generic family, such as 'monospace'. DirectWrite has no families for the generic families, unlike
/// fontconfig, so this names the fonts that come with Windows for each of them.
pub(super) fn windows_family_for_generic_family(family: &Utf16FlyString) -> Cow<'_, [u16]> {
    let family = family.to_utf16();
    let windows_family = [
        ("serif", "Times New Roman"),
        ("sans-serif", "Arial"),
        ("monospace", "Consolas"),
        ("cursive", "Comic Sans MS"),
        ("fantasy", "Impact"),
        ("math", "Cambria Math"),
    ]
    .into_iter()
    .find(|(generic_family, _)| family.iter().copied().eq(generic_family.encode_utf16()));
    windows_family.map_or(family, |(_, name)| name.encode_utf16().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_stay_in_the_ranges_of_direct_write() {
        let style = |weight, width, slope| {
            let style = DirectWriteStyle::from(FfiFaceStyle { weight, width, slope });
            (style.weight, style.stretch, style.style)
        };
        assert_eq!(style(400, 5, 0), (400, 5, 0));
        assert_eq!(style(700, 3, 1), (700, 3, 2));
        assert_eq!(style(0, 0, 2), (1, 1, 1));
        assert_eq!(style(1000, 10, 3), (999, 9, 0));
    }

    #[cfg(feature = "link-harfbuzz")]
    #[test]
    fn generic_families_name_the_fonts_of_windows() {
        let resolve =
            |name| String::from_utf16(&windows_family_for_generic_family(&Utf16FlyString::from_utf8(name))).unwrap();
        assert_eq!(resolve("serif"), "Times New Roman");
        assert_eq!(resolve("sans-serif"), "Arial");
        assert_eq!(resolve("monospace"), "Consolas");
        assert_eq!(resolve("cursive"), "Comic Sans MS");
        assert_eq!(resolve("fantasy"), "Impact");
        assert_eq!(resolve("math"), "Cambria Math");
        assert_eq!(resolve("Serif"), "Serif");
        assert_eq!(resolve("Segoe UI"), "Segoe UI");
    }

    #[test]
    fn names_end_with_a_null_character() {
        assert_eq!(null_terminated(&[]), [0]);
        assert_eq!(null_terminated(&[0x41, 0x42]), [0x41, 0x42, 0]);
    }
}
