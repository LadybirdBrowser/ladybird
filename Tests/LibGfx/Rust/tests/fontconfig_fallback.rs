/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(feature = "fontconfig")]

use ak::Span;
use libgfx_font_tests::fontconfig::{
    FC_WEIGHT_BOLD, FC_WEIGHT_MEDIUM, FC_WEIGHT_REGULAR, ListedFont, TestConfiguration,
};
use libgfx_font_tests::{
    fallback_typeface, font_of, font_of_family, font_path, install_font_service, style, text_font,
};
use libgfx_rust::typeface::Typeface;
use std::ffi::{CStr, c_void};
use std::sync::{Arc, Once};

/// The color emoji font that comes with Ladybird, if the build has it.
const BUNDLED_EMOJI_FONT: Option<&str> = option_env!("LADYBIRD_NOTO_EMOJI_FONT");

// Lato covers the requested character on disk, but the configuration excludes its glyphs for bold text.
const RULES: &str = r#"<fontconfig>
    <match target="pattern">
        <edit name="family" mode="append" binding="strong"><string>Lato</string></edit>
    </match>
    <match target="pattern">
        <test name="slant"><const>italic</const></test>
        <edit name="family" mode="prepend" binding="strong"><string>Medium</string></edit>
    </match>
    <match target="pattern">
        <test name="weight" compare="more_eq"><const>bold</const></test>
        <edit name="family" mode="prepend" binding="strong"><string>Older</string></edit>
    </match>
    <match target="pattern">
        <test name="weight"><const>medium</const></test>
        <edit name="weight" mode="assign"><const>bold</const></edit>
    </match>
    <match target="font">
        <test name="family"><string>Lato</string></test>
        <test target="pattern" name="weight"><const>bold</const></test>
        <edit name="charset" mode="assign"><charset/></edit>
    </match>
    <match target="font">
        <test name="family"><string>Noto Color Faces</string></test>
        <test target="pattern" name="weight"><const>bold</const></test>
        <edit name="charset" mode="assign"><charset/></edit>
    </match>
</fontconfig>"#;

fn install_configuration() {
    // SAFETY: Every test waits for this before it does anything, so no other thread reads the environment.
    unsafe { std::env::set_var("FC_LANG", "en-US") };
    let text_font_path = &font_path("text.ttf");
    let collection_path = &font_path("styles.ttc");
    let configuration = TestConfiguration::new();
    configuration.add_font_file(text_font_path);
    // The first candidate is no longer available. The next one has exactly the same character coverage.
    configuration.put_missing_font_first();
    configuration.add_font_file(collection_path);

    let font = |family, path, weight, version, languages, code_points| ListedFont {
        family,
        path,
        index: 0,
        is_scalable: true,
        weight,
        version,
        languages,
        code_points,
    };
    let mongolian: &[&CStr] = &[c"mn"];
    let english_and_mongolian: &[&CStr] = &[c"en", c"mn"];
    let regular_or_bold = |weight, version, languages, code_points| {
        font(
            c"Mongolian Test",
            collection_path,
            weight,
            version,
            languages,
            code_points,
        )
    };
    for listed_font in [
        font(c"Medium", text_font_path, FC_WEIGHT_MEDIUM, 3, mongolian, &[0x1825]),
        font(c"Older", text_font_path, FC_WEIGHT_REGULAR, 1, mongolian, &[0x11660]),
        font(
            c"Newer",
            collection_path,
            FC_WEIGHT_REGULAR,
            2,
            &[c"und"],
            &[0x1825, 0x11660],
        ),
        regular_or_bold(FC_WEIGHT_REGULAR, 1, mongolian, &[0x1824, 0x1826]),
        ListedFont {
            index: 1,
            ..regular_or_bold(FC_WEIGHT_BOLD, 1, english_and_mongolian, &[0x1824])
        },
        ListedFont {
            index: 1,
            is_scalable: false,
            ..regular_or_bold(FC_WEIGHT_BOLD, 2, english_and_mongolian, &[0x1826, 0x1827])
        },
    ] {
        configuration.list_font(&listed_font);
    }

    if BUNDLED_EMOJI_FONT.is_some() {
        configuration.add_font_file(&font_path("colrv1-noname.ttf"));
        configuration.add_font_file(&font_path("mono-emoji.ttf"));
    }
    configuration.add_rules(RULES);
    configuration.install();
    install_font_service(&[]);
}

fn match_code_point(code_point: u32, weight: u16, slope: u8, prefer_color_emoji: bool) -> Option<Arc<Typeface>> {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(install_configuration);
    fallback_typeface(code_point, &text_font(), style(weight, slope), prefer_color_emoji)
}

#[track_caller]
fn assert_is_from_file(typeface: Option<Arc<Typeface>>, file_name: &str) {
    let typeface = typeface.expect("a font has the code point");
    assert!(typeface.facts().font_data.as_slice() == std::fs::read(font_path(file_name)).unwrap());
}

#[track_caller]
fn assert_is_face(typeface: Option<Arc<Typeface>>, ttc_index: u32) {
    assert_eq!(
        typeface.expect("a font has the code point").facts().ttc_index,
        ttc_index
    );
}

#[test]
fn fallback_skips_an_unloadable_face_with_identical_coverage() {
    assert_is_from_file(match_code_point('A'.into(), 400, 0, false), "text.ttf");
}

#[test]
fn fallback_prefers_regular_weight_then_the_newer_font() {
    for code_point in [0x1825, 0x11660] {
        assert_is_from_file(match_code_point(code_point, 400, 0, false), "styles.ttc");
    }
}

#[test]
fn italic_fallback_honors_a_family_rule_for_slant() {
    assert_is_from_file(match_code_point(0x1825, 400, 1, false), "text.ttf");
}

#[test]
fn bold_fallback_honors_a_family_rule_for_weight() {
    assert_is_from_file(match_code_point(0x11660, 700, 0, false), "text.ttf");
}

#[test]
fn bold_fallback_keeps_the_regular_family_when_the_preferred_family_lacks_the_character() {
    assert_is_from_file(match_code_point(0x1825, 700, 0, false), "styles.ttc");
}

#[test]
fn fallback_respects_configured_character_coverage() {
    assert_is_from_file(match_code_point('B'.into(), 700, 0, false), "styles.ttc");
}

#[test]
fn bold_fallback_uses_the_bold_face_of_the_selected_family() {
    assert_is_face(match_code_point('B'.into(), 700, 0, false), 1);
}

#[test]
fn bitmap_fallback_only_applies_when_no_scalable_face_covers_the_character() {
    assert_is_face(match_code_point(0x1826, 700, 0, false), 0);
    assert_is_face(match_code_point(0x1827, 700, 0, false), 1);
}

#[test]
fn normal_fallback_prefers_regular_even_when_only_bold_matches_the_locale() {
    assert_is_face(match_code_point(0x1824, 400, 0, false), 0);
}

#[test]
fn fallback_uses_the_same_substituted_weight_as_family_matching() {
    let fallback = match_code_point('B'.into(), 500, 0, false).unwrap();
    let font = font_of_family("Collection Test", 12.0, 500).unwrap();
    assert_eq!(fallback.facts().ttc_index, 1);
    assert!(Arc::ptr_eq(font.typeface(), &fallback));
}

#[test]
fn italic_fallback_keeps_a_family_without_an_italic_face() {
    assert_is_from_file(match_code_point('C'.into(), 400, 1, false), "text.ttf");
}

#[test]
fn emoji_fallback_prefers_installed_color_glyphs() {
    if BUNDLED_EMOJI_FONT.is_none() {
        return;
    }
    for code_point in [0x1f41e, 0x1f537, 0x1f539] {
        let font = font_of(&match_code_point(code_point, 400, 0, true).unwrap(), 12.0);
        assert!(font.is_emoji_font());
        assert!(font.contains_glyph(code_point));
        assert!(match_code_point(code_point, 400, 0, false).is_none());
    }
    assert!(match_code_point(0x10ffff, 400, 0, true).is_none());

    assert_is_from_file(match_code_point(0x1f600, 400, 0, true), "colrv1-noname.ttf");
}

#[test]
fn emoji_fallback_uses_bundled_color_before_an_installed_outline() {
    if BUNDLED_EMOJI_FONT.is_none() {
        return;
    }
    let is_emoji_font = |prefer_color_emoji| {
        let typeface = match_code_point(0x1f600, 700, 0, prefer_color_emoji).unwrap();
        font_of(&typeface, 12.0).is_emoji_font()
    };
    assert!(!is_emoji_font(false));
    assert!(is_emoji_font(true));
}

/// Finds the bundled font where the build has it, rather than among the resources of an installed Ladybird.
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_gfx_visit_font_files(
    uri: Span<u8>,
    context: *mut c_void,
    visit: extern "C" fn(*mut c_void, Span<u8>, *mut c_void),
) {
    type VisitFontFiles =
        unsafe extern "C" fn(Span<u8>, *mut c_void, extern "C" fn(*mut c_void, Span<u8>, *mut c_void));
    let uri = match (uri.as_slice(), BUNDLED_EMOJI_FONT) {
        (b"resource://ladybird/Noto-COLRv1.ttf", Some(path)) => format!("file://{path}").into_bytes(),
        (uri, _) => uri.to_vec(),
    };
    // SAFETY: LibGfx has the function, which this declares as the crate does.
    unsafe {
        let visit_font_files = libc::dlsym(libc::RTLD_NEXT, c"ladybird_gfx_visit_font_files".as_ptr());
        assert!(!visit_font_files.is_null());
        std::mem::transmute::<*mut c_void, VisitFontFiles>(visit_font_files)(Span::new(&uri), context, visit);
    }
}
