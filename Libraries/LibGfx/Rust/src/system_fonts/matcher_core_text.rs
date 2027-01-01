/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Matches installed fonts by the rules of CoreText.

use super::code_point_text::CodePointText;
use super::core_text::*;
pub(super) use super::core_text_font::{open_platform_font, system_ui_typeface};
use super::core_text_rules::{
    self, FileFaceKey, core_text_slant, core_text_weight, core_text_width, face_index_of, is_family_that_a_name_matches,
};
use super::matcher::{PlatformFontName, SystemFontMatch, loadable_file};
use crate::face::FfiFaceStyle;
use crate::font_data::FontData;
use ak::{Span, Utf16FlyString};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::os::unix::ffi::OsStringExt;
use std::ptr;
use std::sync::{LazyLock, Mutex};

const NORMAL_WIDTH: u16 = 5;

fn descriptor(family: &CFString, style: FfiFaceStyle) -> Option<Owned<CTFontDescriptor>> {
    let trait_numbers = [
        (kCTFontWeightTrait, double(core_text_weight(style.weight))),
        (kCTFontWidthTrait, double(core_text_width(style.width))),
        (kCTFontSlantTrait, double(core_text_slant(style.slope))),
    ];
    let traits: Vec<_> = trait_numbers
        .iter()
        .filter_map(|(key, number)| Some((key.as_object(), number.as_ref()?.as_object())))
        .collect();
    let traits = dictionary(&traits)?;
    let attributes = dictionary(&[
        (kCTFontTraitsAttribute.as_object(), traits.as_object()),
        (kCTFontFamilyNameAttribute.as_object(), family.as_object()),
    ])?;
    CTFontDescriptorCreateWithAttributes(&attributes)
}

fn font_for_family(family: &CFString, style: FfiFaceStyle, size: f64) -> Option<(Owned<CTFont>, Vec<u16>)> {
    let descriptor = descriptor(family, style)?;
    core_text_rules::match_family(
        &code_units_of(family),
        |options| {
            let font = CTFontCreateWithFontDescriptorAndOptions(&descriptor, size, None, options)?;
            let name = CTFontCopyFamilyName(&font)?;
            Some((font, code_units_of(&name)))
        },
        |font| super::core_text_font::face_of(font),
    )
}

/// The face of a family that has the style closest to the requested one, if the family is installed.
fn match_font_for_family(family: &CFString, style: FfiFaceStyle) -> Option<Owned<CTFont>> {
    Some(font_for_family(family, style, 0.0)?.0)
}

/// The caller releases the font.
#[unsafe(no_mangle)]
pub extern "C" fn font_database_rust_create_core_text_font(
    family: Span<u8>,
    weight: u16,
    slope: u8,
    size: f64,
) -> *const c_void {
    let style = FfiFaceStyle {
        weight,
        width: NORMAL_WIDTH,
        slope,
    };
    std::str::from_utf8(family.as_slice())
        .ok()
        .and_then(string_from_utf8)
        .and_then(|family| font_for_family(&family, style, size))
        .map_or(ptr::null(), |(font, _)| {
            ptr::from_ref::<CTFont>(&ManuallyDrop::new(font)).cast()
        })
}

/// The face index in a font file that a CoreText font has. A fallback font covers many code points, and each code point
/// that a page asks for gives the same font again, so the answer is kept.
fn file_face_index_of(font: &CTFont, path: &[u8], postscript_name: &[u16]) -> Option<u32> {
    static FACE_INDICES: LazyLock<Mutex<HashMap<FileFaceKey, Option<u32>>>> = LazyLock::new(Mutex::default);
    let face_indices = || FACE_INDICES.lock().expect("nothing panics with the indices");

    let variation = variation_of(font).unwrap_or_default();
    let key = FileFaceKey::new(path.to_vec(), postscript_name.to_vec(), &variation);
    if let Some(ttc_index) = face_indices().get(&key) {
        return *ttc_index;
    }
    let family = CTFontCopyFamilyName(font).map(|family| code_units_of(&family));
    let ttc_index = FontData::of_installed_file(path)
        .and_then(|data| face_index_of(data.bytes(), postscript_name, family.as_deref(), &variation));
    face_indices().insert(key, ttc_index);
    ttc_index
}

/// The file of a font that CoreText gives, if a typeface loads its face, or else the PostScript name to open it by.
fn match_of(font: &CTFont) -> Option<SystemFontMatch> {
    let postscript_name = code_units_of(&*CTFontCopyPostScriptName(font)?);
    // SAFETY: The attribute is a URL.
    let url = CTFontCopyAttribute(font, kCTFontURLAttribute).map(|url| unsafe { url.downcast::<CFURL>() });
    if let Some(path) = url.and_then(|url| path_of(&url))
        && let Some(ttc_index) = file_face_index_of(font, &path, &postscript_name)
        && let Some(file) = loadable_file(&path, ttc_index)
    {
        return Some(SystemFontMatch::File(file));
    }
    let postscript_name = String::from_utf16(&postscript_name).ok()?;
    Some(SystemFontMatch::PlatformFont(PlatformFontName(postscript_name)))
}

pub(super) fn match_family_style(family: &Utf16FlyString, style: FfiFaceStyle) -> Option<SystemFontMatch> {
    match_of(&*match_font_for_family(&*string(&family.to_utf16())?, style)?)
}

pub(super) fn match_code_point(
    code_point: u32,
    base_family: &Utf16FlyString,
    style: FfiFaceStyle,
    prefer_color_emoji: bool,
) -> Option<SystemFontMatch> {
    // No font has a code point that is a surrogate or that is past the last code point.
    char::from_u32(code_point)?;
    let text = CodePointText::new(code_point);
    let text = text.code_units();

    // The cascade list of the base family gives the font for the code point, so that a monospace family falls back to
    // monospace glyphs, e.g. Without an installed base family, the font that the user reads documents in gives it. A
    // base family with a monochrome glyph for the code point would win over the color emoji font, so an emoji search
    // goes without one.
    let normal_style = FfiFaceStyle {
        weight: 400,
        width: NORMAL_WIDTH,
        slope: 0,
    };
    let base_font = (!base_family.is_empty() && !prefer_color_emoji)
        .then(|| match_font_for_family(&*string(&base_family.to_utf16())?, normal_style))
        .flatten()
        .or_else(|| CTFontCreateUIFontForLanguage(K_CT_FONT_UI_FONT_USER, 0.0, None))?;

    // https://www.unicode.org/reports/tr51/#Emoji_Script
    // The script subtag Zsye asks for emoji presentation, which CoreText gives with a color emoji font.
    let language = prefer_color_emoji.then(|| string_from_utf8("und-Zsye")).flatten();
    let mut fallback_font =
        font_for_string(&base_font, text, language.as_deref()).filter(|font| has_glyph(font, text))?;

    // https://www.unicode.org/reports/tr51/#Presentation_Style
    // Where CoreText answers with a color font for a code point asked for in text presentation, the text presentation
    // selector after the code point makes it look for a monochrome glyph instead.
    if !prefer_color_emoji && CTFontGetSymbolicTraits(&fallback_font) & K_CT_FONT_TRAIT_COLOR_GLYPHS != 0 {
        const TEXT_PRESENTATION_SELECTOR: u16 = 0xFE0E;
        let text_presentation = [text, &[TEXT_PRESENTATION_SELECTOR]].concat();
        if let Some(text_font) = font_for_string(&base_font, &text_presentation, None)
            && has_glyph(&text_font, text)
        {
            fallback_font = text_font;
        }
    }

    // The fallback font has the style of the base font, so look for a face of its family with the requested style
    // that also has the code point.
    if let Some(fallback_family) = CTFontCopyFamilyName(&fallback_font)
        && is_family_that_a_name_matches(&code_units_of(&fallback_family))
        && let Some(styled_font) = match_font_for_family(&fallback_family, style)
        && has_glyph(&styled_font, text)
    {
        fallback_font = styled_font;
    }

    match_of(&fallback_font)
}

pub(super) fn resolve_family(family: &Utf16FlyString, weight: u16, slope: u8) -> Option<Utf16FlyString> {
    let style = FfiFaceStyle {
        weight,
        width: NORMAL_WIDTH,
        slope,
    };
    let (_, name) = font_for_family(&*string(&family.to_utf16())?, style, 0.0)?;
    Some(Utf16FlyString::from_utf16(&name))
}

pub(super) fn installed_font_paths() -> Vec<Vec<u8>> {
    let home_directory = std::env::home_dir().map_or_else(Vec::new, |path| path.into_os_string().into_vec());
    let urls = CTFontManagerCopyAvailableFontURLs();
    // SAFETY: CoreText lists URLs.
    let files = urls
        .iter()
        .flat_map(|urls| unsafe { items_of::<CFURL>(urls) }.filter_map(path_of));
    core_text_rules::installed_font_paths(&home_directory, files)
}
