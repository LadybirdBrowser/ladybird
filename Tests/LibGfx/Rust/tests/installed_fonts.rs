/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(any(feature = "core-text", feature = "fontconfig"))]

use libgfx_font_tests::{
    bundled_font_path, fallback_typeface, font_of, font_path, install_font_file, style, typeface_of_file,
};
use libgfx_rust::font::{EmojiPresentation, emoji_presentation_for_code_point};
use libgfx_rust::font_database::font_database_rust_fallback_count;
use std::sync::Once;

fn install_fonts() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| install_font_file(&bundled_font_path()));
}

#[test]
fn variation_selectors_decide_the_presentation_of_an_emoji() {
    const GRIN: u32 = 0x1f600;
    let presentation = |is_emoji, forced| EmojiPresentation { is_emoji, forced };
    let presentation_before = |next_code_point| emoji_presentation_for_code_point(GRIN, next_code_point, None);
    assert_eq!(presentation_before(None), presentation(true, false));
    assert_eq!(presentation_before(Some(0xfe0f)), presentation(true, true));
    assert_eq!(presentation_before(Some(0xfe0e)), presentation(false, true));
}

// The answer depends on the installed font set alone, so every thread must reach the same one and the memo must match a
// code point once however many threads ask at the same moment.
#[test]
fn fallback_fonts_can_be_matched_on_several_threads() {
    install_fonts();
    const CODE_POINT: u32 = 0x4e2d;
    let typeface = typeface_of_file(&font_path("text.ttf"));
    let base_font = font_of(&typeface, 12.0);
    let regular = style(400, 0);
    let match_font = || fallback_typeface(CODE_POINT, &base_font, regular, false).map(|typeface| typeface.facts().id);
    // NB: A machine without a font covering this code point answers with none, and that is an answer the memo keeps like
    //     any other, so this test does not depend on what is installed.
    let matched = std::thread::scope(|scope| {
        let threads = [(); 8].map(|()| scope.spawn(match_font));
        threads.map(|thread| thread.join().unwrap())
    });
    assert_eq!(matched, [match_font(); 8]);
    assert_eq!(font_database_rust_fallback_count(), 1);

    // The size of the text is no part of the question, so it does not grow the memo.
    fallback_typeface(CODE_POINT, &font_of(&typeface, 13.0), regular, false);
    assert_eq!(font_database_rust_fallback_count(), 1);

    // A different style is a different question, not another answer to the same one.
    fallback_typeface(CODE_POINT, &base_font, style(700, 0), false);
    assert_eq!(font_database_rust_fallback_count(), 2);
}

// A system UI font is one variable face for every style, so its typeface and its fonts answer with the style that they
// were asked for, also after the typeface crosses IPC.
#[cfg(target_os = "macos")]
#[test]
fn an_italic_system_ui_font_keeps_its_slope_with_variations() {
    use ak::Span;
    use libgfx_rust::font::{FfiFontRequest, FfiVariationAxis};
    use libgfx_rust::font_database::FontDatabase;
    use libgfx_rust::typeface::SystemUiFontKind;
    use libgfx_rust::typeface_source::TypefaceSource;
    use std::sync::Arc;

    install_fonts();
    let provider = &FontDatabase::of_process().provider;
    let typeface = provider
        .system_ui_typeface(SystemUiFontKind::System, style(400, 1))
        .unwrap();
    let axis = |tag: &[u8; 4], value| FfiVariationAxis { tag: *tag, value };
    let font = typeface.font_for(&FfiFontRequest {
        variations: Span::new(&[axis(b"opsz", 28.0), axis(b"wdth", 100.0), axis(b"wght", 400.0)]),
        ..FfiFontRequest::at_size(21.0)
    });
    assert_eq!(font.facts().style.slope, 1);
    assert_eq!(font.typeface().facts().style.slope, 1);

    let received = TypefaceSource::of(&typeface).load().unwrap();
    assert!(Arc::ptr_eq(&received, &typeface));
}
