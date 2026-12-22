/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Matches installed fonts by the rules of DirectWrite.

use super::code_point_text::CodePointText;
use super::direct_write_rules::{DirectWriteStyle, null_terminated, windows_family_for_generic_family};
use super::matcher::{SystemFontMatch, loadable_file};
use crate::face::FfiFaceStyle;
use ak::Utf16FlyString;
use std::ptr;
use std::sync::OnceLock;
use windows::Win32::Globalization::GetUserDefaultLocaleName;
use windows::Win32::Graphics::DirectWrite::*;
use windows::core::{BOOL, Interface, OutRef, PCWSTR, implement, w};

/// `LOCALE_NAME_MAX_LENGTH`
const LOCALE_NAME_MAX_LENGTH: usize = 85;

struct DirectWrite {
    _factory: IDWriteFactory2,
    system_fonts: IDWriteFontCollection,
    system_fallback: IDWriteFontFallback,
    /// The locale of the user, which picks among the fonts of a script, ending with a null character.
    user_locale: Vec<u16>,
}

impl DirectWrite {
    fn new() -> windows::core::Result<Self> {
        // SAFETY: The factory gives objects of its own to locals.
        unsafe {
            // IDWriteFactory2 and its system font fallback need Windows 8.1 or later.
            let factory: IDWriteFactory2 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut system_fonts = None;
            factory.GetSystemFontCollection(&raw mut system_fonts, false)?;
            let system_fallback = factory.GetSystemFontFallback()?;
            Ok(Self {
                _factory: factory,
                system_fonts: system_fonts.ok_or_else(windows::core::Error::empty)?,
                system_fallback,
                user_locale: user_locale(),
            })
        }
    }

    fn of_process() -> Option<&'static Self> {
        static DIRECT_WRITE: OnceLock<Option<DirectWrite>> = OnceLock::new();
        DIRECT_WRITE.get_or_init(|| Self::new().ok()).as_ref()
    }

    fn match_font_for_family(&self, family: &[u16], style: FfiFaceStyle) -> Option<IDWriteFont> {
        let family_name = null_terminated(family);
        let style = DirectWriteStyle::from(style);
        let mut family_index = 0;
        let mut exists = BOOL(0);
        // SAFETY: The name ends with a null character, and the calls write to locals.
        unsafe {
            self.system_fonts
                .FindFamilyName(PCWSTR(family_name.as_ptr()), &raw mut family_index, &raw mut exists)
                .ok()?;
            if !exists.as_bool() {
                return None;
            }
            self.system_fonts
                .GetFontFamily(family_index)
                .ok()?
                .GetFirstMatchingFont(
                    DWRITE_FONT_WEIGHT(style.weight),
                    DWRITE_FONT_STRETCH(style.stretch),
                    DWRITE_FONT_STYLE(style.style),
                )
                .ok()
        }
    }
}

fn user_locale() -> Vec<u16> {
    let mut locale = [0; LOCALE_NAME_MAX_LENGTH];
    // SAFETY: The function writes no more than the buffer has room for.
    let length = unsafe { GetUserDefaultLocaleName(&mut locale) };
    let locale = &locale[..usize::try_from(length).unwrap_or(0)];
    let end = locale.iter().position(|&code_unit| code_unit == 0);
    null_terminated(&locale[..end.unwrap_or(locale.len())])
}

/// The text of one code point, which the font fallback of DirectWrite reads.
#[implement(IDWriteTextAnalysisSource)]
struct FallbackText {
    text: CodePointText,
    /// A locale that lives as long as the process.
    locale: PCWSTR,
}

/// # Safety
/// The pointers must be valid to write to.
unsafe fn lend(code_units: &[u16], text: *mut *mut u16, length: *mut u32) {
    let start = if code_units.is_empty() {
        ptr::null()
    } else {
        code_units.as_ptr()
    };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        *text = start.cast_mut();
        *length = code_units.len() as u32;
    }
}

// SAFETY, for the methods: DirectWrite passes pointers that it reads the answers from. It reads the text and the locale
//         only while the source is alive.
impl IDWriteTextAnalysisSource_Impl for FallbackText_Impl {
    fn GetTextAtPosition(&self, position: u32, text: *mut *mut u16, length: *mut u32) -> windows::core::Result<()> {
        // SAFETY: See above.
        unsafe { lend(self.text.text_from(position), text, length) };
        Ok(())
    }

    fn GetTextBeforePosition(&self, position: u32, text: *mut *mut u16, length: *mut u32) -> windows::core::Result<()> {
        // SAFETY: See above.
        unsafe { lend(self.text.text_before(position), text, length) };
        Ok(())
    }

    fn GetParagraphReadingDirection(&self) -> DWRITE_READING_DIRECTION {
        DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
    }

    fn GetLocaleName(&self, position: u32, length: *mut u32, locale: *mut *mut u16) -> windows::core::Result<()> {
        // SAFETY: See above.
        unsafe {
            *length = self.text.text_from(position).len() as u32;
            *locale = self.locale.as_ptr().cast_mut();
        }
        Ok(())
    }

    fn GetNumberSubstitution(
        &self,
        position: u32,
        length: *mut u32,
        number_substitution: OutRef<IDWriteNumberSubstitution>,
    ) -> windows::core::Result<()> {
        // The text has no digits to substitute.
        // SAFETY: See above.
        unsafe { *length = self.text.text_from(position).len() as u32 };
        number_substitution.write(None)
    }
}

/// The path and the face index of a font that DirectWrite gives, if it is in a local file. DirectWrite gives a named
/// instance of a variable font as the face at its default coordinates.
fn file_of(font: &IDWriteFont) -> Option<(String, u32)> {
    // SAFETY: The calls write to locals, and the reference key lives as long as the file that gives it.
    unsafe {
        let face = font.CreateFontFace().ok()?;

        // A face whose data is in several files cannot be loaded from one of them.
        let mut file_count = 0;
        face.GetFiles(&raw mut file_count, None).ok()?;
        if file_count != 1 {
            return None;
        }
        let mut file = None;
        face.GetFiles(&raw mut file_count, Some(&raw mut file)).ok()?;
        let file: IDWriteFontFile = file?;

        let mut reference_key = ptr::null_mut();
        let mut reference_key_size = 0;
        file.GetReferenceKey(&raw mut reference_key, &raw mut reference_key_size)
            .ok()?;
        let loader: IDWriteLocalFontFileLoader = file.GetLoader().ok()?.cast().ok()?;

        let path_length = loader
            .GetFilePathLengthFromKey(reference_key, reference_key_size)
            .ok()? as usize;
        let mut path = vec![0; path_length + 1];
        loader
            .GetFilePathFromKey(reference_key, reference_key_size, &mut path)
            .ok()?;
        Some((String::from_utf16(&path[..path_length]).ok()?, face.GetIndex()))
    }
}

/// The match for a font that DirectWrite gives, if a typeface loads from its file.
fn match_of(font: &IDWriteFont) -> Option<SystemFontMatch> {
    let (path, ttc_index) = file_of(font)?;
    loadable_file(path.as_bytes(), ttc_index).map(SystemFontMatch::File)
}

pub(super) fn match_family_style(family: &Utf16FlyString, style: FfiFaceStyle) -> Option<SystemFontMatch> {
    match_of(&DirectWrite::of_process()?.match_font_for_family(&family.to_utf16(), style)?)
}

pub(super) fn match_code_point(
    code_point: u32,
    base_family: &Utf16FlyString,
    style: FfiFaceStyle,
    prefer_color_emoji: bool,
) -> Option<SystemFontMatch> {
    let direct_write = DirectWrite::of_process()?;
    if code_point > 0x10FFFF {
        return None;
    }

    // https://www.unicode.org/reports/tr51/#Emoji_Script
    // The script subtag Zsye asks for emoji presentation, which DirectWrite gives with a color emoji font.
    // A base family with a monochrome glyph for the code point would win over the color emoji font, so an emoji search
    // goes without one.
    let text = CodePointText::new(code_point);
    let text_length = text.code_units().len() as u32;
    let source: IDWriteTextAnalysisSource = FallbackText {
        text,
        locale: if prefer_color_emoji {
            w!("und-Zsye")
        } else {
            PCWSTR(direct_write.user_locale.as_ptr())
        },
    }
    .into();
    let base_family_name = null_terminated(&base_family.to_utf16());
    let base_family_name = if base_family.is_empty() || prefer_color_emoji {
        PCWSTR::null()
    } else {
        PCWSTR(base_family_name.as_ptr())
    };
    let style = DirectWriteStyle::from(style);
    let mut mapped_length = 0;
    let mut font = None;
    let mut scale = 1.0;
    // SAFETY: The name is null or ends with a null character, and the call writes to locals.
    unsafe {
        direct_write.system_fallback.MapCharacters(
            &source,
            0,
            text_length,
            &direct_write.system_fonts,
            base_family_name,
            DWRITE_FONT_WEIGHT(style.weight),
            DWRITE_FONT_STYLE(style.style),
            DWRITE_FONT_STRETCH(style.stretch),
            &raw mut mapped_length,
            &raw mut font,
            &raw mut scale,
        )
    }
    .ok()?;
    match_of(&font?)
}

pub(super) fn resolve_family(family: &Utf16FlyString, weight: u16, slope: u8) -> Option<Utf16FlyString> {
    let style = FfiFaceStyle {
        weight,
        width: 5,
        slope,
    };
    let font = DirectWrite::of_process()?.match_font_for_family(&windows_family_for_generic_family(family), style)?;
    // SAFETY: The calls write to locals, and the buffer has room for the name and its null character.
    unsafe {
        let family_names = font.GetFontFamily().ok()?.GetFamilyNames().ok()?;

        // The US English name, or else the first name.
        let mut name_index = 0;
        let mut exists = BOOL(0);
        let found = family_names.FindLocaleName(w!("en-us"), &raw mut name_index, &raw mut exists);
        if found.is_err() || !exists.as_bool() {
            name_index = 0;
        }

        let name_length = family_names.GetStringLength(name_index).ok()? as usize;
        let mut name = vec![0; name_length + 1];
        family_names.GetString(name_index, &mut name).ok()?;
        Some(Utf16FlyString::from_utf16(&name[..name_length]))
    }
}
