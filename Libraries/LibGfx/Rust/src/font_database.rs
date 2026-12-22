/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The installed fonts of a process, which every copy of this crate asks for fonts.

use crate::face::FfiFaceStyle;
use crate::font::{FfiFontRequest, FfiShapeFeature, FfiVariationAxis, Font};
use crate::typeface::{FfiSystemFontIdentifier, Typeface};
use ak::{FastHasher, Span, Utf16FlyString};
use hashbrown::HashMap;
use std::ffi::c_void;
use std::hash::BuildHasherDefault;
use std::ptr;
use std::sync::{Arc, Mutex, MutexGuard};

unsafe extern "C" {
    // The process-wide state this crate is not allowed to hold; see `LibGfx/RustProcessState.cpp`.
    safe fn ladybird_gfx_process_font_database() -> *const c_void;
}

/// Whether the platform keeps fallback fonts per font family, so that they depend on the family of the text.
const FALLBACK_DEPENDS_ON_BASE_FAMILY: bool = cfg!(any(target_os = "macos", windows));

/// What decides which installed font covers a code point that the fonts of a page do not have.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct FallbackQuery {
    pub(crate) code_point: u32,
    /// Empty where the family of the text does not matter.
    pub(crate) base_family: Utf16FlyString,
    pub(crate) style: FfiFaceStyle,
    pub(crate) prefer_color_emoji: bool,
}

/// A face of a family: one that is loaded, or what `typeface_by_id()` loads it by.
#[allow(
    dead_code,
    reason = "only the copies of the crate that have `system_fonts` make these"
)]
pub(crate) enum FamilyFace<'a> {
    Loaded(&'a Typeface),
    Listed(FfiSystemFontIdentifier),
}

/// Answers from the installed fonts. Any thread may ask.
///
/// NB: Every copy of the crate calls the provider through its vtable, which is in LibGfx's copy.
pub(crate) trait SystemFontProvider: Send + Sync {
    fn typeface(&self, family: &Utf16FlyString, style: FfiFaceStyle) -> Option<Arc<Typeface>>;
    /// The callback must not ask the provider anything.
    fn for_each_face(&self, family: &Utf16FlyString, callback: &mut dyn FnMut(FfiFaceStyle, FamilyFace));
    fn has_family(&self, family: &Utf16FlyString) -> bool;
    fn typeface_by_id(&self, identifier: FfiSystemFontIdentifier) -> Option<Arc<Typeface>>;
    fn typeface_by_local_name(&self, name: &Utf16FlyString) -> Option<Arc<Typeface>>;
    fn typeface_for_code_point(&self, query: &FallbackQuery) -> Option<Arc<Typeface>>;
    fn resolve_family(&self, family: &Utf16FlyString, weight: u16, slope: u8) -> Option<Utf16FlyString>;
}

type FallbackTypefaces = HashMap<FallbackQuery, Option<Arc<Typeface>>, BuildHasherDefault<FastHasher>>;

/// A process has one at most, for as long as it lives.
pub(crate) struct FontDatabase {
    pub(crate) provider: Box<dyn SystemFontProvider>,
    /// The installed font that covers a code point at one style. The answer depends on the query and the font set alone,
    /// never on a document, so one memo serves every document in the process.
    /// A miss is an answer too: without it every code point no family covers asks the provider again on every lookup,
    /// and for the shared provider that is an IPC round trip.
    /// NB: The memo holds typefaces, not fonts, so a font of each size that a page asks for lives only while it is in use
    ///     or among the fonts made last, instead of for as long as the process.
    pub(crate) fallback_typefaces: Mutex<FallbackTypefaces>,
}

impl FontDatabase {
    fn installed() -> Option<&'static Self> {
        // SAFETY: The process only has a database that `system_fonts` made, which is never freed.
        unsafe { ladybird_gfx_process_font_database().cast::<Self>().as_ref() }
    }

    /// A process installs its fonts before it uses them.
    pub(crate) fn of_process() -> &'static Self {
        Self::installed().expect("the process has no fonts")
    }

    fn fallback_typefaces(&self) -> MutexGuard<'_, FallbackTypefaces> {
        self.fallback_typefaces.lock().expect("matching a font does not panic")
    }

    /// The typeface for a code point of text that has `base_font` as its first font.
    pub(crate) fn fallback_typeface(
        &self,
        code_point: u32,
        base_font: &Font,
        style: FfiFaceStyle,
        prefer_color_emoji: bool,
    ) -> Option<Arc<Typeface>> {
        let base_family = if FALLBACK_DEPENDS_ON_BASE_FAMILY {
            base_font.typeface().facts().family.clone()
        } else {
            Utf16FlyString::default()
        };
        let query = FallbackQuery {
            code_point,
            base_family,
            style,
            prefer_color_emoji,
        };
        // NB: The lookup runs under the lock rather than beside it, so one code point is matched once
        //     even when several threads want it. The cost falls on misses only.
        self.fallback_typefaces()
            .entry(query)
            .or_insert_with_key(|query| self.provider.typeface_for_code_point(query))
            .clone()
    }
}

fn default_variations(point_size: f32, style: FfiFaceStyle) -> [FfiVariationAxis; 3] {
    let width = match style.width {
        1 => 50.0,
        2 => 62.5,
        3 => 75.0,
        4 => 87.5,
        6 => 112.5,
        7 => 125.0,
        8 => 150.0,
        9 => 200.0,
        _ => 100.0,
    };
    let axis = |tag: &[u8; 4], value| FfiVariationAxis { tag: *tag, value };
    [
        // NB: We use the pixel size for 'opsz'
        axis(b"opsz", point_size / 0.75),
        axis(b"wdth", width),
        axis(b"wght", style.weight.into()),
    ]
}

/// The font of a family at a size and a style, whose reference the caller gets, or null if no installed font matches.
/// Without variations or features, the font has those of text at its size and style with no others set.
#[unsafe(no_mangle)]
pub extern "C" fn font_database_rust_font(
    family: &Utf16FlyString,
    style: &FfiFaceStyle,
    point_size: f32,
    variations: Option<&Span<FfiVariationAxis>>,
    features: Option<&Span<FfiShapeFeature>>,
) -> *const Font {
    let Some(typeface) = FontDatabase::of_process().provider.typeface(family, *style) else {
        return ptr::null();
    };
    let default_variations = default_variations(point_size, *style);
    // NB: These shape features match those applied when all CSS properties are initial values
    let default_features = [*b"clig", *b"kern", *b"liga"].map(|tag| FfiShapeFeature {
        tag,
        value: 1,
        ..Default::default()
    });
    Arc::into_raw(typeface.font(&FfiFontRequest {
        variations: variations.copied().unwrap_or(Span::new(&default_variations)),
        features: features.copied().unwrap_or(Span::new(&default_features)),
        ..FfiFontRequest::at_size(point_size)
    }))
}

/// Calls `visit` with each face of a family: its style, and its typeface if that is loaded, or else its identifier. The
/// callback must not use the font database.
#[unsafe(no_mangle)]
pub extern "C" fn font_database_rust_for_each_face(
    family: &Utf16FlyString,
    context: *mut c_void,
    visit: extern "C" fn(*mut c_void, &FfiFaceStyle, *const Typeface, &FfiSystemFontIdentifier),
) {
    let mut visit_face = |style, face: FamilyFace| match face {
        FamilyFace::Loaded(typeface) => visit(context, &style, typeface, &FfiSystemFontIdentifier::default()),
        FamilyFace::Listed(identifier) => visit(context, &style, ptr::null(), &identifier),
    };
    FontDatabase::of_process()
        .provider
        .for_each_face(family, &mut visit_face);
}

#[unsafe(no_mangle)]
pub extern "C" fn font_database_rust_has_family(family: &Utf16FlyString) -> bool {
    FontDatabase::of_process().provider.has_family(family)
}

fn into_raw_or_null(typeface: Option<Arc<Typeface>>) -> *const Typeface {
    typeface.map_or(ptr::null(), Arc::into_raw)
}

/// The typeface that an identifier names, whose reference the caller gets, or null.
#[unsafe(no_mangle)]
pub extern "C" fn font_database_rust_typeface_by_id(identifier: &FfiSystemFontIdentifier) -> *const Typeface {
    into_raw_or_null(FontDatabase::of_process().provider.typeface_by_id(*identifier))
}

/// The typeface that has this full name or PostScript name, whose reference the caller gets, or null.
#[unsafe(no_mangle)]
pub extern "C" fn font_database_rust_typeface_by_local_name(name: &Utf16FlyString) -> *const Typeface {
    into_raw_or_null(FontDatabase::of_process().provider.typeface_by_local_name(name))
}

/// The installed family that the platform matches for a family name, as the word of an `AK::Utf16FlyString` that the
/// caller takes over, or zero.
#[unsafe(no_mangle)]
pub extern "C" fn font_database_rust_resolve_family(family: &Utf16FlyString, weight: u16, slope: u8) -> usize {
    FontDatabase::of_process()
        .provider
        .resolve_family(family, weight, slope)
        .map_or(0, Utf16FlyString::into_raw)
}

/// How many answers the memo of fallback fonts has, which is none before the process installs its fonts.
#[unsafe(no_mangle)]
pub extern "C" fn font_database_rust_fallback_count() -> usize {
    FontDatabase::installed().map_or(0, |database| database.fallback_typefaces().len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_width_uses_the_normal_variation_width() {
        let style = FfiFaceStyle {
            weight: 400,
            width: 99,
            slope: 0,
        };
        let axes = default_variations(12.0, style).map(|axis| (axis.tag, axis.value));
        assert_eq!(axes, [(*b"opsz", 16.0), (*b"wdth", 100.0), (*b"wght", 400.0)]);
    }
}
