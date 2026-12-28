/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Configurations of Fontconfig that have only the fonts and the rules that a test gives them.

use libgfx_rust::font::FontHandle;
use libgfx_rust::fontconfig::{FontHintingStyle, FontRenderingOptions, fontconfig_rust_rendering_options};
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::path::Path;

pub const FC_MONO: c_int = 100;
pub const FC_WEIGHT_REGULAR: c_int = 80;
pub const FC_WEIGHT_MEDIUM: c_int = 100;
pub const FC_WEIGHT_BOLD: c_int = 200;

/// How the configuration asks for a font to be drawn, at its size times a scale.
pub fn rendering_options(font: &FontHandle, scale: f32) -> FontRenderingOptions {
    let mut options = FontRenderingOptions {
        hinting_style: FontHintingStyle::None,
        force_autohinting: false,
        allows_lcd_text: false,
    };
    fontconfig_rust_rendering_options(font.facts(), scale, &mut options);
    options
}

/// `FcSetApplication` of `FcSetName`
const APPLICATION_FONTS: c_uint = 1;

/// `FcFontSet`
#[repr(C)]
struct FcFontSet {
    font_count: c_int,
    capacity: c_int,
    fonts: *mut *mut c_void,
}

// NB: The configurations, the patterns and the sets of characters and languages are all opaque here.
unsafe extern "C" {
    fn FcConfigCreate() -> *mut c_void;
    fn FcConfigSetCurrent(config: *mut c_void) -> c_int;
    fn FcConfigAppFontAddFile(config: *mut c_void, file: *const c_char) -> c_int;
    fn FcConfigGetFonts(config: *mut c_void, set: c_uint) -> *mut FcFontSet;
    fn FcConfigParseAndLoadFromMemory(config: *mut c_void, buffer: *const c_char, complain: c_int) -> c_int;

    fn FcFontSetAdd(set: *mut FcFontSet, font: *mut c_void) -> c_int;

    fn FcPatternCreate() -> *mut c_void;
    fn FcPatternDuplicate(pattern: *const c_void) -> *mut c_void;
    fn FcPatternDel(pattern: *mut c_void, object: *const c_char) -> c_int;
    fn FcPatternAddInteger(pattern: *mut c_void, object: *const c_char, value: c_int) -> c_int;
    fn FcPatternAddString(pattern: *mut c_void, object: *const c_char, value: *const c_char) -> c_int;
    fn FcPatternAddBool(pattern: *mut c_void, object: *const c_char, value: c_int) -> c_int;
    fn FcPatternAddCharSet(pattern: *mut c_void, object: *const c_char, value: *const c_void) -> c_int;
    fn FcPatternAddLangSet(pattern: *mut c_void, object: *const c_char, value: *const c_void) -> c_int;

    fn FcCharSetCreate() -> *mut c_void;
    fn FcCharSetAddChar(char_set: *mut c_void, code_point: c_uint) -> c_int;
    fn FcCharSetDestroy(char_set: *mut c_void);

    fn FcLangSetCreate() -> *mut c_void;
    fn FcLangSetAdd(languages: *mut c_void, language: *const c_char) -> c_int;
    fn FcLangSetDestroy(languages: *mut c_void);
}

fn c_string(path: &Path) -> CString {
    CString::new(path.as_os_str().as_encoded_bytes()).expect("the path has no null byte")
}

/// A font that the configuration only says is there.
pub struct ListedFont<'a> {
    pub family: &'a CStr,
    pub path: &'a Path,
    pub index: c_int,
    pub is_scalable: bool,
    pub weight: c_int,
    pub version: c_int,
    pub languages: &'a [&'a CStr],
    pub code_points: &'a [u32],
}

/// A configuration that lives as long as the process.
pub struct TestConfiguration(*mut c_void);

impl TestConfiguration {
    pub fn new() -> Self {
        // SAFETY: This makes an empty configuration.
        let configuration = unsafe { FcConfigCreate() };
        assert!(!configuration.is_null());
        Self(configuration)
    }

    pub fn add_font_file(&self, path: &Path) {
        // SAFETY: The configuration is live, and the call reads the path.
        assert_ne!(unsafe { FcConfigAppFontAddFile(self.0, c_string(path).as_ptr()) }, 0);
    }

    pub fn add_rules(&self, rules: &str) {
        let rules = CString::new(rules).expect("the rules have no null byte");
        // SAFETY: The configuration is live, and the call reads the rules.
        assert_ne!(unsafe { FcConfigParseAndLoadFromMemory(self.0, rules.as_ptr(), 1) }, 0);
    }

    fn fonts(&self) -> *mut FcFontSet {
        // SAFETY: The configuration is live.
        let fonts = unsafe { FcConfigGetFonts(self.0, APPLICATION_FONTS) };
        assert!(!fonts.is_null(), "the configuration has fonts");
        fonts
    }

    /// Lists a font with the coverage of the only one that is there, in front of it, whose file is missing.
    pub fn put_missing_font_first(&self) {
        let fonts = self.fonts();
        // SAFETY: The configuration owns its fonts and the one added to them, and nothing else uses them yet.
        unsafe {
            assert_eq!((*fonts).font_count, 1);
            let missing = FcPatternDuplicate(*(*fonts).fonts);
            FcPatternDel(missing, c"file".as_ptr());
            assert_ne!(
                FcPatternAddString(missing, c"file".as_ptr(), c"missing-font.ttf".as_ptr()),
                0
            );
            assert_ne!(FcFontSetAdd(fonts, missing), 0);
            std::ptr::swap((*fonts).fonts, (*fonts).fonts.add(1));
        }
    }

    pub fn mark_only_font_as_monospaced(&self) {
        let fonts = self.fonts();
        // SAFETY: The configuration owns its fonts, and nothing else uses them yet.
        unsafe {
            assert_eq!((*fonts).font_count, 1);
            let font = *(*fonts).fonts;
            FcPatternDel(font, c"spacing".as_ptr());
            assert_ne!(FcPatternAddInteger(font, c"spacing".as_ptr(), FC_MONO), 0);
        }
    }

    pub fn list_font(&self, font: &ListedFont) {
        let path = c_string(font.path);
        // SAFETY: The pattern copies what is added to it, and the configuration takes over the pattern.
        unsafe {
            let char_set = FcCharSetCreate();
            for &code_point in font.code_points {
                assert_ne!(FcCharSetAddChar(char_set, code_point), 0);
            }
            let languages = FcLangSetCreate();
            for language in font.languages {
                assert_ne!(FcLangSetAdd(languages, language.as_ptr()), 0);
            }
            let pattern = FcPatternCreate();
            let added = [
                FcPatternAddString(pattern, c"family".as_ptr(), font.family.as_ptr()),
                FcPatternAddString(pattern, c"file".as_ptr(), path.as_ptr()),
                FcPatternAddInteger(pattern, c"index".as_ptr(), font.index),
                FcPatternAddBool(pattern, c"scalable".as_ptr(), font.is_scalable.into()),
                FcPatternAddInteger(pattern, c"weight".as_ptr(), font.weight),
                FcPatternAddInteger(pattern, c"fontversion".as_ptr(), font.version),
                FcPatternAddLangSet(pattern, c"lang".as_ptr(), languages),
                FcPatternAddCharSet(pattern, c"charset".as_ptr(), char_set),
            ];
            assert!(!added.contains(&0));
            FcLangSetDestroy(languages);
            FcCharSetDestroy(char_set);
            assert_ne!(FcFontSetAdd(self.fonts(), pattern), 0);
        }
    }

    /// Has the process use the configuration from now on.
    pub fn install(self) {
        // SAFETY: The configuration is live.
        assert_ne!(unsafe { FcConfigSetCurrent(self.0) }, 0);
    }
}
