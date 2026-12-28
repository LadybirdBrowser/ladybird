/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(feature = "fontconfig")]

use libgfx_font_tests::fontconfig::TestConfiguration;
use libgfx_font_tests::{fallback_typeface, font_path, install_fonts_of_this_process, style, text_font};
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicU32, Ordering};

static SORT_COUNT: AtomicU32 = AtomicU32::new(0);

/// Counts the calls that the crate makes to the function of Fontconfig.
#[unsafe(no_mangle)]
unsafe extern "C" fn FcFontSort(
    configuration: *mut c_void,
    pattern: *mut c_void,
    trim: c_int,
    char_set: *mut *mut c_void,
    result: *mut c_int,
) -> *mut c_void {
    type Sort = unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *mut *mut c_void, *mut c_int) -> *mut c_void;
    SORT_COUNT.fetch_add(1, Ordering::Relaxed);
    // SAFETY: Fontconfig has the function, which this declares as fontconfig.h does.
    unsafe {
        let sort = libc::dlsym(libc::RTLD_NEXT, c"FcFontSort".as_ptr());
        assert!(!sort.is_null());
        std::mem::transmute::<*mut c_void, Sort>(sort)(configuration, pattern, trim, char_set, result)
    }
}

#[test]
fn fallback_sorts_once_per_emoji_preference_without_style_rules() {
    let configuration = TestConfiguration::new();
    configuration.add_font_file(&font_path("text.ttf"));
    configuration.add_font_file(&font_path("colrv1-noname.ttf"));
    configuration.install();
    install_fonts_of_this_process();
    let base_font = text_font();

    for (prefer_color_emoji, code_point) in [(false, 'A'.into()), (true, 0x1f600)] {
        let count_before = SORT_COUNT.load(Ordering::Relaxed);
        for weight in [100, 200, 300, 400, 450, 500, 600, 650, 700, 800, 900] {
            for slope in 0..3 {
                let typeface = fallback_typeface(code_point, &base_font, style(weight, slope), prefer_color_emoji);
                assert!(typeface.is_some());
            }
        }
        assert_eq!(SORT_COUNT.load(Ordering::Relaxed) - count_before, 1);
    }
}
