/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Matches installed fonts by the rules of the platform. Each face that a match gives is one that a typeface loads from.

use super::catalog::FontFileFormat;
use super::font_files::{SystemFontFile, canonical_path, load_face};
use crate::font_data::FontData;
use crate::typeface::Typeface;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

#[cfg(all(feature = "core-text", not(test)))]
use super::matcher_core_text as platform;
#[cfg(all(feature = "direct-write", not(test)))]
use super::matcher_direct_write as platform;
#[cfg(all(feature = "fontconfig", not(test)))]
use super::matcher_fontconfig as platform;
#[cfg(test)]
use super::test_support::matcher as platform;

/// A platform without a font matcher matches no installed fonts.
#[cfg(not(any(feature = "fontconfig", feature = "direct-write", feature = "core-text", test)))]
mod platform {
    use super::SystemFontMatch;
    use crate::face::FfiFaceStyle;
    use ak::Utf16FlyString;

    pub(in crate::system_fonts) fn match_family_style(
        _family: &Utf16FlyString,
        _style: FfiFaceStyle,
    ) -> Option<SystemFontMatch> {
        None
    }

    pub(in crate::system_fonts) fn match_code_point(
        _code_point: u32,
        _base_family: &Utf16FlyString,
        _style: FfiFaceStyle,
        _prefer_color_emoji: bool,
    ) -> Option<SystemFontMatch> {
        None
    }

    pub(in crate::system_fonts) fn resolve_family(
        _family: &Utf16FlyString,
        _weight: u16,
        _slope: u8,
    ) -> Option<Utf16FlyString> {
        None
    }
}

/// `match_family_style()` gives the face for a family and a style, if the family is installed.
///
/// `match_code_point()` gives the face for a code point that the fonts of a page do not have. Where the platform keeps a
/// list of fallback fonts per font, the list of the installed family that the base family names is searched first.
///
/// `resolve_family()` gives the installed family that the platform matches for a family name: for a generic family, such
/// as 'sans-serif', or for a family that the platform substitutes another for, such as a metric-compatible family for
/// 'Arial'.
pub(super) use platform::{match_code_point, match_family_style, resolve_family};

/// The PostScript name that the client opens an installed font by, for faces whose data the platform does not load back.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct PlatformFontName(pub(super) String);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum SystemFontMatch {
    File(SystemFontFile),
    #[allow(dead_code, reason = "only CoreText gives fonts by name")]
    PlatformFont(PlatformFontName),
}

// A fallback font covers many code points, and each code point that a page asks for matches the same face again. So
// each face is checked and loaded only once.
#[derive(Default)]
struct MatchCaches {
    /// By the path and the face index that a match gave.
    loadable_files: HashMap<(Vec<u8>, u32), Option<SystemFontFile>>,
    typefaces: HashMap<SystemFontMatch, Arc<Typeface>>,
}

fn match_caches() -> MutexGuard<'static, MatchCaches> {
    static MATCH_CACHES: LazyLock<Mutex<MatchCaches>> = LazyLock::new(Mutex::default);
    MATCH_CACHES.lock().expect("nothing panics with the caches")
}

fn format_of(bytes: &[u8]) -> FontFileFormat {
    // https://www.w3.org/TR/WOFF/#WOFFHeader
    if bytes.starts_with(b"wOFF") {
        return FontFileFormat::Woff;
    }
    FontFileFormat::OpenType
}

fn find_loadable_file(path: &[u8], ttc_index: u32) -> Option<SystemFontFile> {
    let path = canonical_path(path).ok()?;
    let data = FontData::of_installed_file(&path)?;
    let format = format_of(data.bytes());
    let data = match format {
        FontFileFormat::OpenType => data,
        FontFileFormat::Woff => FontData::unpack(data.bytes()).ok()?,
    };
    data.typeface(ttc_index, None).ok()?;
    // The compositor draws the faces of installed fonts with CoreText, which does not load every face that HarfBuzz
    // reads, such as one with hvgl outlines.
    #[cfg(all(feature = "core-text", not(test)))]
    if super::core_text_font::faces_that_core_text_loads(&data, &[ttc_index]) != [true] {
        return None;
    }
    Some(SystemFontFile {
        path,
        ttc_index,
        format,
    })
}

/// The face of an installed font file at its canonical path, if a typeface loads from it.
pub(super) fn loadable_file(path: &[u8], ttc_index: u32) -> Option<SystemFontFile> {
    let face = (path.to_vec(), ttc_index);
    if let Some(file) = match_caches().loadable_files.get(&face) {
        return file.clone();
    }
    let file = find_loadable_file(path, ttc_index);
    match_caches().loadable_files.insert(face, file.clone());
    file
}

/// The typeface of a match, or None if it does not load any more.
pub(super) fn load(font: SystemFontMatch) -> Option<Arc<Typeface>> {
    if let Some(typeface) = match_caches().typefaces.get(&font) {
        return Some(typeface.clone());
    }
    let typeface = match &font {
        SystemFontMatch::File(file) => {
            let data = FontData::of_installed_file(&file.path)?;
            load_face(&data, file.ttc_index, file.format, None).ok()?
        }
        SystemFontMatch::PlatformFont(name) => open_platform_font(name, None)?,
    };
    Some(match_caches().typefaces.entry(font).or_insert(typeface).clone())
}

/// The installed font that has a PostScript name.
#[cfg(any(feature = "core-text", test))]
pub(super) use platform::open_platform_font;

/// Only CoreText gives fonts by name.
#[cfg(not(any(feature = "core-text", test)))]
pub(super) fn open_platform_font(
    _name: &PlatformFontName,
    _system_font_identifier: Option<crate::typeface::FfiSystemFontIdentifier>,
) -> Option<Arc<Typeface>> {
    None
}

/// The system UI font of a design, which answers with the style that it was asked for.
#[cfg(all(feature = "core-text", not(test)))]
pub(super) use platform::system_ui_typeface;

/// Only CoreText has system UI fonts that no family name matches.
#[cfg(not(all(feature = "core-text", not(test))))]
pub(super) fn system_ui_typeface(
    _kind: crate::typeface::SystemUiFontKind,
    _style: crate::face::FfiFaceStyle,
) -> Option<Arc<Typeface>> {
    None
}
