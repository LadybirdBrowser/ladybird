/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Matches installed fonts with CoreText and DirectWrite, which C++ calls in SystemFontMatcherCoreText.cpp and
//! SystemFontMatcherDirectWrite.cpp.

#[cfg(target_os = "macos")]
use super::matcher::PlatformFontName;
use super::matcher::{SystemFontMatch, loadable_file};
use super::to_utf8;
use crate::face::FfiFaceStyle;
#[cfg(target_os = "macos")]
use crate::typeface::{FfiSystemFontIdentifier, Typeface};
use ak::{Span, Utf16FlyString};
use std::ffi::c_void;
#[cfg(target_os = "macos")]
use std::sync::Arc;

/// Takes the face of a font file that matches, and returns whether a typeface loads from it.
type ReceiveFile = extern "C" fn(result: *mut c_void, path: Span<u8>, ttc_index: u32) -> bool;
/// Takes the PostScript name of a font that matches.
type ReceivePlatformFont = extern "C" fn(result: *mut c_void, postscript_name: Span<u8>);

unsafe extern "C" {
    fn ladybird_gfx_match_family_style(
        family: Span<u8>,
        style: &FfiFaceStyle,
        result: *mut c_void,
        receive_file: ReceiveFile,
        receive_platform_font: ReceivePlatformFont,
    );
    fn ladybird_gfx_match_code_point(
        code_point: u32,
        base_family: Span<u8>,
        style: &FfiFaceStyle,
        prefer_color_emoji: bool,
        result: *mut c_void,
        receive_file: ReceiveFile,
        receive_platform_font: ReceivePlatformFont,
    );
    /// Gives the word of an `AK::Utf16FlyString` that the caller takes over, or zero.
    safe fn ladybird_gfx_resolve_family(family: Span<u8>, weight: u16, slope: u8) -> usize;
    /// Calls `visit` with each directory or file that has installed fonts.
    #[cfg(target_os = "macos")]
    fn ladybird_gfx_visit_installed_font_paths(context: *mut c_void, visit: extern "C" fn(*mut c_void, Span<u8>));
    /// Gives the typeface of the font with a PostScript name, with a reference that the caller takes over, or null.
    #[cfg(target_os = "macos")]
    fn ladybird_gfx_open_platform_font(
        postscript_name: Span<u8>,
        system_font_identifier: Option<&FfiSystemFontIdentifier>,
    ) -> *const c_void;
}

extern "C" fn receive_file(result: *mut c_void, path: Span<u8>, ttc_index: u32) -> bool {
    let Some(file) = loadable_file(path.as_slice(), ttc_index) else {
        return false;
    };
    // SAFETY: This is the result of the function below that called C++, which nothing else uses during the call.
    unsafe { *result.cast::<Option<SystemFontMatch>>() = Some(SystemFontMatch::File(file)) };
    true
}

#[cfg(target_os = "macos")]
extern "C" fn receive_platform_font(result: *mut c_void, postscript_name: Span<u8>) {
    let name = String::from_utf8_lossy(postscript_name.as_slice()).into_owned();
    // SAFETY: As in receive_file().
    unsafe { *result.cast::<Option<SystemFontMatch>>() = Some(SystemFontMatch::PlatformFont(PlatformFontName(name))) };
}

/// DirectWrite gives no font by name.
#[cfg(windows)]
extern "C" fn receive_platform_font(_result: *mut c_void, _postscript_name: Span<u8>) {}

pub(super) fn match_family_style(family: &Utf16FlyString, style: FfiFaceStyle) -> Option<SystemFontMatch> {
    let mut result = None::<SystemFontMatch>;
    // SAFETY: The receivers get the result that they write to.
    unsafe {
        ladybird_gfx_match_family_style(
            Span::new(to_utf8(family).as_bytes()),
            &style,
            (&raw mut result).cast(),
            receive_file,
            receive_platform_font,
        );
    }
    result
}

pub(super) fn match_code_point(
    code_point: u32,
    base_family: &Utf16FlyString,
    style: FfiFaceStyle,
    prefer_color_emoji: bool,
) -> Option<SystemFontMatch> {
    let mut result = None::<SystemFontMatch>;
    // SAFETY: The receivers get the result that they write to.
    unsafe {
        ladybird_gfx_match_code_point(
            code_point,
            Span::new(to_utf8(base_family).as_bytes()),
            &style,
            prefer_color_emoji,
            (&raw mut result).cast(),
            receive_file,
            receive_platform_font,
        );
    }
    result
}

pub(super) fn resolve_family(family: &Utf16FlyString, weight: u16, slope: u8) -> Option<Utf16FlyString> {
    let name = ladybird_gfx_resolve_family(Span::new(to_utf8(family).as_bytes()), weight, slope);
    // SAFETY: C++ gives up its reference to the name.
    (name != 0).then(|| unsafe { Utf16FlyString::from_raw_owned(name) })
}

#[cfg(target_os = "macos")]
pub(super) fn installed_font_paths() -> Vec<Vec<u8>> {
    extern "C" fn append(paths: *mut c_void, path: Span<u8>) {
        // SAFETY: These are the paths below, which nothing else uses during the call.
        unsafe { &mut *paths.cast::<Vec<Vec<u8>>>() }.push(path.as_slice().to_vec());
    }

    let mut paths = Vec::<Vec<u8>>::new();
    // SAFETY: The function gets the context that it goes with.
    unsafe { ladybird_gfx_visit_installed_font_paths((&raw mut paths).cast(), append) };
    paths
}

#[cfg(target_os = "macos")]
pub(super) fn open_platform_font(
    name: &PlatformFontName,
    system_font_identifier: Option<FfiSystemFontIdentifier>,
) -> Option<Arc<Typeface>> {
    // SAFETY: C++ gives up its reference to the typeface.
    unsafe {
        let typeface = ladybird_gfx_open_platform_font(Span::new(name.0.as_bytes()), system_font_identifier.as_ref());
        (!typeface.is_null()).then(|| Arc::from_raw(typeface.cast::<Typeface>()))
    }
}
