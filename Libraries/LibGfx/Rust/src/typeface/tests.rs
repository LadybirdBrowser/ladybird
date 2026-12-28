/*
 * Copyright (c) 2023, Tim Ledbetter <timledbetter@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::font::{FfiFontMetricsOverrides, FfiFontPaletteOverride, FfiShapeFeature};
use crate::font_data::FontData;
use crate::system_fonts::test_support::typeface_of_file;

fn font_data_of_test_input(path: &str) -> Result<FontData, &'static str> {
    let test_inputs = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../Tests/LibGfx/test-inputs");
    FontData::unpack(&std::fs::read(format!("{test_inputs}/{path}")).expect("the tests have this font"))
}

fn font_at_size(typeface: &Arc<Typeface>, point_size: f32) -> FontHandle {
    typeface.font_for(&FfiFontRequest::at_size(point_size))
}

fn font_with_variations(typeface: &Arc<Typeface>, weight: f32) -> FontHandle {
    let axis = |tag: &[u8; 4], value| FfiVariationAxis { tag: *tag, value };
    typeface.font_for(&FfiFontRequest {
        variations: Span::new(&[axis(b"opsz", 16.0), axis(b"wdth", 100.0), axis(b"wght", weight)]),
        ..FfiFontRequest::at_size(12.0)
    })
}

#[test]
fn only_a_color_font_is_an_emoji_font() {
    for (file, is_emoji_font) in [
        ("colrv1-noname.ttf", true),
        ("mono-emoji.ttf", false),
        ("text.ttf", false),
    ] {
        let font = font_at_size(&typeface_of_file(file), 12.0);
        assert_eq!(font.is_emoji_font(), is_emoji_font, "{file}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn metrics_of_a_linux_system_font_enclose_the_legacy_ascent_and_descent() {
    let identifier = FfiSystemFontIdentifier {
        generation: 1,
        face_id: 1,
    };
    let data = font_data_of_test_input("fonts/text.ttf").unwrap();
    let font = font_at_size(&data.typeface(0, Some(identifier)).unwrap(), 12.0);
    assert_eq!(font.facts().metrics.ascent, 16.0);
    assert_eq!(font.facts().metrics.descent, 4.0);
}

#[test]
fn a_font_collection_keeps_the_style_of_each_face() {
    let data = font_data_of_test_input("fonts/styles.ttc").unwrap();
    for (ttc_index, weight, slope) in [(0, 400, 0), (1, 700, 0), (2, 400, 1)] {
        let style = FfiFaceStyle {
            weight,
            width: 5,
            slope,
        };
        let typeface = data.typeface(ttc_index, None).unwrap();
        assert_eq!(typeface.facts().style, style);
        assert_eq!(typeface.facts().ttc_index, ttc_index);
        let font = font_with_variations(&typeface, weight.into());
        assert_eq!(font.facts().style, style);
        assert!(font.contains_glyph('a'.into()));
    }
    assert!(data.typeface(3, None).is_err());
}

#[test]
fn variations_decide_the_weight_of_a_font() {
    // The weight axis of the face goes from 300 to 700.
    let typeface = typeface_of_file("mono-emoji.ttf");
    assert_eq!(typeface.facts().style.weight, 400);
    assert_eq!(font_with_variations(&typeface, 650.0).facts().style.weight, 650);
    assert_eq!(font_with_variations(&typeface, 900.0).facts().style.weight, 700);
}

#[test]
fn equal_requests_get_the_same_font() {
    let typeface = typeface_of_file("text.ttf");
    let nothing_else = FfiFontRequest::at_size(12.0);
    let features = [FfiShapeFeature {
        tag: *b"liga",
        ..Default::default()
    }];
    let request = FfiFontRequest {
        palette_index: 1,
        synthesis: FfiFontSynthesis {
            bold: true,
            ..Default::default()
        },
        metrics_overrides: FfiFontMetricsOverrides {
            ascent: 2.0,
            descent: f32::NAN,
            line_gap: 0.5,
        },
        features: Span::new(&features),
        palette_overrides: Span::new(&[FfiFontPaletteOverride {
            index: 2,
            color: 0xffff0000,
        }]),
        ..nothing_else
    };
    let font = typeface.font_for(&request);
    assert_eq!(font, typeface.font_for(&request));
    for other_request in [
        FfiFontRequest {
            synthesis: nothing_else.synthesis,
            ..request
        },
        FfiFontRequest {
            features: nothing_else.features,
            ..request
        },
        FfiFontRequest {
            metrics_overrides: nothing_else.metrics_overrides,
            ..request
        },
        FfiFontRequest {
            palette_index: nothing_else.palette_index,
            ..request
        },
        FfiFontRequest {
            palette_overrides: nothing_else.palette_overrides,
            ..request
        },
    ] {
        assert_ne!(font, typeface.font_for(&other_request));
    }

    let facts = font.facts();
    assert_eq!(facts.request.features.as_slice(), request.features.as_slice());
    assert_eq!(facts.request.palette_index, 1);
    let [palette_override] = facts.request.palette_overrides.as_slice() else {
        panic!("the font keeps the palette override");
    };
    assert_eq!((palette_override.index, palette_override.color), (2, 0xffff0000));
    assert_eq!(facts.metrics.ascent, 32.0);
    assert_eq!(facts.metrics.line_gap, 8.0);
}

#[test]
fn each_request_for_an_invisible_font_makes_a_new_font() {
    let typeface = typeface_of_file("text.ttf");
    let request = FfiFontRequest {
        is_invisible: true,
        ..FfiFontRequest::at_size(12.0)
    };
    let font = typeface.font_for(&request);
    assert!(font.is_invisible());
    assert_ne!(font, typeface.font_for(&request));
    assert!(!font_at_size(&typeface, 12.0).is_invisible());
}

#[test]
fn a_face_with_a_symbol_cmap_subtable_is_a_symbol_font() {
    let data = font_data_of_test_input("fonts/symbol-face.ttc").unwrap();
    let [symbol_face, text_face] = [0, 1].map(|ttc_index| data.typeface(ttc_index, None).unwrap());
    for face in [&symbol_face, &text_face] {
        assert_eq!(face.facts().family, Utf16FlyString::from_utf8("Symbol Face Test"));
    }
    assert!(symbol_face.facts().is_symbol_font);
    assert!(!text_face.facts().is_symbol_font);

    // The symbol face still maps a letter through its Unicode subtable.
    assert!(font_at_size(&symbol_face, 12.0).contains_glyph('a'.into()));
}

#[test]
fn a_font_is_unpacked_from_woff_and_woff2() {
    for (path, family, glyph_count) in [
        ("woff/valid.woff", "Lato", 7),
        // The size of the font that the header gives is only a hint.
        ("woff2/incorrect_sfnt_size.woff2", "Test", 4),
    ] {
        let typeface = font_data_of_test_input(path).unwrap().typeface(0, None).unwrap();
        assert_eq!(typeface.facts().family, Utf16FlyString::from_utf8(family));
        assert_eq!(typeface.facts().glyph_count, glyph_count);
    }
}

#[test]
fn malformed_woff_and_woff2_files_have_no_typeface() {
    for path in [
        "woff/invalid_sfnt_size.woff",
        "woff/decompressed_table_too_long.woff",
        "woff2/incorrect_compressed_size.woff2",
        "woff2/invalid_numtables.woff2",
    ] {
        let typeface = font_data_of_test_input(path).and_then(|data| data.typeface(0, None));
        assert!(typeface.is_err(), "{path}");
    }
}
