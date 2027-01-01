/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(any(feature = "core-text", feature = "fontconfig"))]

use ak::Utf16FlyString;
use libcore_rust::core_event_loop::OwnedCoreEventLoop;
use libgfx_font_tests::{fallback_typeface, font_directory, font_of_family, install_font_service, style, text_font};
use libgfx_rust::font_database::FontDatabase;
use std::sync::Once;

fn install_fonts() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| install_font_service(&[&font_directory()]));
}

// The document thread is inside a join, pumping nothing, while the pass it waits for needs a code point no family in its
// cascade covers. The answer has to come from a connection the document thread does not own, or this never returns.
#[test]
fn a_question_from_another_thread_is_answered_while_the_document_thread_is_blocked() {
    install_fonts();
    // The document thread's loop exists and is not running, exactly as it will be during a join.
    let _event_loop = OwnedCoreEventLoop::create();
    let base_font = text_font();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            assert!(fallback_typeface('A'.into(), &base_font, style(400, 0), false).is_some());
            // A catalog face carries a face id and no font data, so the first use of any system family has to ask the
            // font service to open the file, from whichever thread uses it first.
            assert!(font_of_family("Collection Test", 12.0, 700).is_some());
            // A @font-face src: local() is not only the main thread's work either: a worker's thread asks it too.
            let local_font = Utf16FlyString::from_utf8("Lato-Bold");
            let provider = &FontDatabase::of_process().provider;
            assert!(provider.typeface_by_local_name(&local_font).is_some());
        });
    });
}

#[cfg(target_os = "macos")]
mod core_text {
    use super::*;
    use libgfx_font_tests::font_of;

    #[test]
    fn installed_families_match_in_any_case_and_style() {
        install_fonts();
        let provider = &FontDatabase::of_process().provider;
        let family = Utf16FlyString::from_utf8("Menlo");
        if !provider.has_family(&family) {
            return;
        }
        let mixed_case = Utf16FlyString::from_utf8("mEnLo");
        for weight in (100..=900).step_by(100) {
            for slope in 0..=2 {
                assert_eq!(
                    provider.resolve_family(&mixed_case, weight, slope).as_ref(),
                    Some(&family)
                );
            }
        }
        for width in 1..=9 {
            let mut requested = style(700, 1);
            requested.width = width;
            let face = provider.typeface(&mixed_case, requested).unwrap();
            assert_eq!(face.facts().family, family);
            let canonical = provider.typeface(&family, requested).unwrap();
            assert_eq!(face.facts().style, canonical.facts().style);
        }
    }

    #[test]
    fn a_platform_font_opens_by_postscript_name_without_its_file() {
        install_fonts();
        let provider = &FontDatabase::of_process().provider;
        let name = "Menlo-Regular";
        let Some(local) = provider.typeface_by_local_name(&Utf16FlyString::from_utf8(name)) else {
            return;
        };
        let platform = provider.open_platform_font(name).unwrap();
        assert!(platform.facts().font_data_owner.is_null());
        assert_eq!(platform.facts().family, local.facts().family);
        assert_eq!(platform.facts().style, local.facts().style);
    }

    #[test]
    fn fonts_are_available_by_family_and_local_name() {
        install_fonts();
        let provider = &FontDatabase::of_process().provider;
        if !provider.has_family(&Utf16FlyString::from_utf8("PingFang SC")) {
            return;
        }
        let has_local_font = |name| {
            let name = Utf16FlyString::from_utf8(name);
            provider.typeface_by_local_name(&name).is_some()
        };
        assert!(font_of_family("PingFang SC", 12.0, 400).is_some());
        assert!(has_local_font("PingFangSC-Regular"));
        assert!(!has_local_font("PingFangSC-Nonexistent"));
    }

    #[test]
    fn code_point_fallback_searches_the_fallback_fonts_of_the_base_family() {
        install_fonts();
        // Menlo has no U+2024 ONE DOT LEADER, and its fallback fonts give one as wide as its own glyphs.
        let base_font = font_of_family("Menlo", 10.5, 400).unwrap();
        let fallback = fallback_typeface(0x2024, &base_font, style(400, 0), false).unwrap();
        let advance = font_of(&fallback, 10.5).horizontal_advance_of_code_point(0x2024);
        let expected_advance = base_font.horizontal_advance_of_code_point('A'.into());
        assert!((advance.unwrap() - expected_advance.unwrap()).abs() < 0.1);
    }

    #[test]
    fn code_point_fallback_finds_a_glyph_for_historic_site() {
        install_fonts();
        let base_font = font_of_family("Arial", 24.0, 400).unwrap();
        let fallback = fallback_typeface(0x26ec, &base_font, style(400, 0), false).unwrap();
        assert!(font_of(&fallback, 24.0).contains_glyph(0x26ec));
    }

    #[test]
    fn code_point_fallback_in_text_presentation_avoids_the_color_emoji_font() {
        install_fonts();
        // U+267F WHEELCHAIR SYMBOL defaults to emoji presentation, and a monochrome font has it too.
        let [color_font, monochrome_font] = [true, false].map(|prefer_color_emoji| {
            fallback_typeface(0x267f, &text_font(), style(400, 0), prefer_color_emoji).unwrap()
        });
        let color_emoji_family = Utf16FlyString::from_utf8("Apple Color Emoji");
        assert_eq!(color_font.facts().family, color_emoji_family);
        assert_ne!(monochrome_font.facts().family, color_emoji_family);
    }
}
