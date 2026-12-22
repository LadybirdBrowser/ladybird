/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A typeface: a face with what its tables say about it, and the fonts that are made of it. A pointer to one is a
//! `Gfx::Typeface` of C++.

use crate::face::{self, FfiFaceStyle, FfiFaceVerticalMetrics, HarfBuzzFace, VariationAxis};
use crate::font::{BoundingBoxInFontUnits, FfiFontRequest, FfiFontSynthesis, FfiVariationAxis, Font};
use crate::harfbuzz::{self, HarfBuzzFont, tag};
use ak::{Span, Utf16FlyString};
use hashbrown::HashTable;
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr::{self, NonNull};
use std::sync::{Arc, Mutex, Weak};

unsafe extern "C" {
    fn ladybird_gfx_typeface_source_reference(source: *const c_void);
    fn ladybird_gfx_typeface_source_release(source: *const c_void);
    fn ladybird_gfx_rasterizer_data_destroy(data: *mut c_void);

    // The process-wide state this crate is not allowed to hold; see `LibGfx/RustProcessState.cpp`.
    safe fn ladybird_gfx_process_next_typeface_id() -> u64;
    safe fn ladybird_gfx_process_typeface_destroyed(typeface_id: u64);
    fn ladybird_gfx_process_keep_recent_font(font: *const c_void) -> *const c_void;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct TypefaceId(pub u64);

/// A `Gfx::SystemFontIdentifier`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FfiSystemFontIdentifier {
    pub generation: u64,
    pub face_id: u64,
}

/// https://drafts.csswg.org/css-fonts-4/#font-synthesis-weight
/// https://drafts.csswg.org/css-fonts-4/#font-synthesis-style
/// What a request for text at this weight and slope (0 normal, 1 italic, 2 oblique) asks to be synthesized of a font,
/// where the request allows synthesis of weight and of style.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontSynthesisRequest {
    pub weight: i32,
    pub slope: u8,
    /// The angle of the oblique style the request asks for, in degrees.
    pub oblique_angle: f32,
    pub allows_weight: bool,
    pub allows_style: bool,
    pub allows_small_caps: bool,
}

/// What a typeface is made of.
#[repr(C)]
pub struct FfiTypefaceRequest<'a> {
    /// The `Gfx::Typeface::Source` that keeps the font data or the HarfBuzz face alive, with a reference that the
    /// typeface takes over.
    pub source: *const c_void,
    /// The font data that has the face, or nothing for a face that comes without its data.
    pub font_data: Span<'static, u8>,
    pub ttc_index: u32,
    /// The `hb_face_t` of a face that comes without its data, with a reference that the typeface takes over, or null.
    pub harfbuzz_face: *mut c_void,
    /// The style that the platform picked the face for, which the typeface answers with whatever its tables say.
    pub fixed_style: Option<&'a FfiFaceStyle>,
    pub system_font_identifier: Option<&'a FfiSystemFontIdentifier>,
}

/// What a rasterizer keeps with a font or a typeface: a `Gfx::RasterizerData`, which C++ makes on first use and
/// publishes with an atomic exchange, or null.
#[repr(transparent)]
pub struct RasterizerData(UnsafeCell<*mut c_void>);

impl Default for RasterizerData {
    fn default() -> Self {
        Self(UnsafeCell::new(ptr::null_mut()))
    }
}

impl Drop for RasterizerData {
    fn drop(&mut self) {
        let data = *self.0.get_mut();
        if !data.is_null() {
            // SAFETY: The slot owns the data that C++ published in it.
            unsafe { ladybird_gfx_rasterizer_data_destroy(data) };
        }
    }
}

/// A reference to a `Gfx::Typeface::Source`.
pub(crate) struct Source(pub(crate) NonNull<c_void>);

// SAFETY: References to a source are counted atomically, and nothing changes what it keeps alive.
unsafe impl Send for Source {}
// SAFETY: See the Send implementation above.
unsafe impl Sync for Source {}

impl Clone for Source {
    fn clone(&self) -> Self {
        // SAFETY: This has a reference to the source.
        unsafe { ladybird_gfx_typeface_source_reference(self.0.as_ptr()) };
        Self(self.0)
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        // SAFETY: This owns the reference that it releases.
        unsafe { ladybird_gfx_typeface_source_release(self.0.as_ptr()) };
    }
}

/// What a typeface answers about itself, which C++ reads in place. Only the data of the rasterizer ever changes.
#[repr(C)]
pub struct TypefaceFacts<'a> {
    pub id: TypefaceId,
    /// The `Gfx::Typeface::Source`, which the typeface owns a reference to.
    pub source: *const c_void,
    pub font_data: Span<'a, u8>,
    pub ttc_index: u32,
    pub has_system_font_identifier: bool,
    pub system_font_identifier: FfiSystemFontIdentifier,
    pub rasterizer_data: RasterizerData,
    /// The immutable `hb_face_t`, which the typeface owns.
    pub harfbuzz_face: *mut c_void,
    /// The name is empty if the face has none.
    pub family: Utf16FlyString,
    pub vertical_metrics: FfiFaceVerticalMetrics,
    pub glyph_count: u32,
    pub units_per_em: u16,
    pub bounding_box: BoundingBoxInFontUnits,
    /// The style of a font without variations.
    pub style: FfiFaceStyle,
    /// Whether the face has a cmap subtable of the Windows symbol encoding, which marks a font of symbols rather than of
    /// text, even where its other subtables map letters (to ornaments, e.g.).
    pub is_symbol_font: bool,
    pub has_weight_axis: bool,
    /// Whether the face has an axis that makes it italic or slanted.
    pub has_slope_axis: bool,
    /// Whether the face has hvgl outlines, which only CoreText draws.
    pub has_hvgl_table: bool,
}

/// A typeface, which is always in an `Arc`.
/// cbindgen:no-export
#[repr(C)]
pub struct Typeface {
    /// The font data lives as long as the source.
    facts: TypefaceFacts<'static>,
    /// The style that the OS/2 and head tables give, which the axes of a variable face can change.
    declared_style: FfiFaceStyle,
    axes: Box<[VariationAxis]>,
    family_contains_emoji: bool,
    /// The fonts that are alive, each with the hash of its request. A font holds its typeface, so the typeface does not
    /// keep its fonts alive.
    fonts: Mutex<HashTable<(u64, Weak<Font>)>>,
    // NB: The facts lend the face to C++. The face can read what the source keeps alive, so the source goes last.
    harfbuzz_face: HarfBuzzFace,
    _source: Source,
}

// SAFETY: Everything but the fonts and the data of the rasterizer is fixed when the typeface is made. A mutex guards the
//         fonts, and C++ publishes the data of the rasterizer atomically. HarfBuzz lets any number of threads read an
//         immutable `hb_face_t` at once, and references to the source are counted atomically.
unsafe impl Send for Typeface {}
// SAFETY: See the Send implementation above.
unsafe impl Sync for Typeface {}

impl Drop for Typeface {
    fn drop(&mut self) {
        ladybird_gfx_process_typeface_destroyed(self.facts.id.0);
    }
}

impl Typeface {
    /// # Safety
    /// The pointers of the request must be what their fields say, and the source must keep the font data, or what the
    /// HarfBuzz face reads, alive and unchanged.
    pub(crate) unsafe fn load(request: &FfiTypefaceRequest) -> Result<Arc<Self>, &'static str> {
        let source = Source(NonNull::new(request.source.cast_mut()).expect("a typeface has a source"));
        let face = if request.harfbuzz_face.is_null() {
            face::load(request.font_data.as_slice(), request.ttc_index)?
        } else {
            // SAFETY: Guaranteed by the caller.
            unsafe { HarfBuzzFace::adopt(request.harfbuzz_face.cast()) }
        };
        let harfbuzz_face = face.as_ptr();
        // SAFETY: The face is live.
        let (units_per_em, glyph_count) = unsafe {
            harfbuzz::hb_face_make_immutable(harfbuzz_face);
            (
                harfbuzz::hb_face_get_upem(harfbuzz_face) as u16,
                harfbuzz::hb_face_get_glyph_count(harfbuzz_face),
            )
        };
        let family = face::read_family(&face).unwrap_or_default();
        let family_contains_emoji = family
            .windows(5)
            .any(|name| name.iter().copied().eq("emoji".encode_utf16()));
        let family = Utf16FlyString::from_utf16(&family);
        let os2 = face.table(tag(*b"OS/2"));
        let axes = face::read_axes(&face);
        let has_axis = |tag| axes.iter().any(|axis| axis.tag == tag);
        let has_weight_axis = has_axis(harfbuzz::OT_TAG_VAR_AXIS_WEIGHT);
        let has_slope_axis = has_axis(harfbuzz::OT_TAG_VAR_AXIS_ITALIC) || has_axis(harfbuzz::OT_TAG_VAR_AXIS_SLANT);
        // NB: No variation changes a fixed style, so such a typeface keeps no axes.
        let (declared_style, axes) = match request.fixed_style {
            Some(style) => (*style, Box::default()),
            None => {
                let head = face.table(tag(*b"head"));
                (face::read_declared_style(head.reader(), os2.reader()), axes)
            }
        };
        Ok(Arc::new(Self {
            facts: TypefaceFacts {
                id: TypefaceId(ladybird_gfx_process_next_typeface_id()),
                source: request.source,
                font_data: request.font_data,
                ttc_index: request.ttc_index,
                has_system_font_identifier: request.system_font_identifier.is_some(),
                system_font_identifier: request.system_font_identifier.copied().unwrap_or_default(),
                rasterizer_data: RasterizerData::default(),
                harfbuzz_face: harfbuzz_face.cast(),
                family,
                vertical_metrics: face::read_vertical_metrics(&face, os2.reader()),
                glyph_count,
                units_per_em,
                bounding_box: face::read_bounding_box(&face, units_per_em),
                style: face::style_for_variations(declared_style, &axes, &[]),
                is_symbol_font: face::has_windows_symbol_encoding(face.table(tag(*b"cmap")).reader()),
                has_weight_axis,
                has_slope_axis,
                has_hvgl_table: face.has_table(tag(*b"hvgl")),
            },
            declared_style,
            axes,
            family_contains_emoji,
            fonts: Mutex::default(),
            harfbuzz_face: face,
            _source: source,
        }))
    }

    /// A reference to a typeface that C++ lends.
    ///
    /// # Safety
    /// `typeface` must be null or a live `Gfx::Typeface`.
    pub unsafe fn retain(typeface: *const c_void) -> Option<Arc<Self>> {
        let typeface = typeface.cast::<Self>();
        // SAFETY: Guaranteed by the caller.
        (!typeface.is_null()).then(|| unsafe {
            Arc::increment_strong_count(typeface);
            Arc::from_raw(typeface)
        })
    }

    /// The facts, whose font data is lent no longer than the typeface is.
    pub(crate) fn facts(&self) -> &TypefaceFacts<'_> {
        &self.facts
    }

    pub(crate) fn face(&self) -> &HarfBuzzFace {
        &self.harfbuzz_face
    }

    pub(crate) fn style_for_variations(&self, variations: &[FfiVariationAxis]) -> FfiFaceStyle {
        face::style_for_variations(self.declared_style, &self.axes, variations)
    }

    /// NOTE: This is a heuristic approach to determine if a font is an emoji font.
    ///       AFAIK there is no definitive way to know this from the font data itself.
    pub(crate) fn is_emoji_font(&self, font: &HarfBuzzFont) -> bool {
        // 1. If the family name contains "emoji", it's probably an emoji font.

        // 2. Check for color font tables and absence of regular text glyphs.
        let has_glyph = |character: char| font.nominal_glyph(character.into()).is_some();
        let looks_like_text = has_glyph('A') && has_glyph('a');

        // NB: HarfBuzz validates the entire COLR table when asked about layers or paints.
        //     Checking the table directory avoids paging in megabytes of glyph data during font fallback.
        let has_color_tables = || {
            let has_table = |name| self.harfbuzz_face.has_table(tag(name));
            has_table(*b"COLR")
                || has_table(*b"SVG ")
                || has_table(*b"sbix")
                || (has_table(*b"CBDT") && has_table(*b"CBLC"))
        };

        !looks_like_text && (self.family_contains_emoji || has_color_tables())
    }

    pub(crate) fn synthesis_for(
        &self,
        request: &FontSynthesisRequest,
        variations: &[FfiVariationAxis],
    ) -> FfiFontSynthesis {
        // NB: A slant of 90 degrees has an infinite skew, so a synthetic oblique stops just short of it.
        const MAX_SYNTHETIC_OBLIQUE_ANGLE: f32 = 89.0;

        let style = self.style_for_variations(variations);
        let mut synthesis = FfiFontSynthesis {
            allows_small_caps: request.allows_small_caps,
            ..Default::default()
        };
        // A face that is lighter than bold is drawn bolder for a bold request. A variable face whose weight axis stops
        // short of the weight asked for is drawn at the end of its axis instead, as its designer made it.
        if request.allows_weight && request.weight >= 600 && style.weight < 600 && !self.facts.has_weight_axis {
            synthesis.bold = true;
        }
        // An upright face is slanted for an italic or oblique request, unless its axes give it a slant of its own.
        if request.allows_style && request.slope != 0 && style.slope == 0 && !self.facts.has_slope_axis {
            synthesis.oblique_angle = request
                .oblique_angle
                .clamp(-MAX_SYNTHETIC_OBLIQUE_ANGLE, MAX_SYNTHETIC_OBLIQUE_ANGLE);
        }
        synthesis
    }

    /// The font of this typeface that a request asks for: the one that is alive, or else a new one. Each request for an
    /// invisible font makes a new one.
    pub(crate) fn font(self: &Arc<Self>, request: &FfiFontRequest) -> Arc<Font> {
        if request.is_invisible {
            return Font::new(self.clone(), request);
        }
        let hash = request.cache_hash();
        // NB: This may hold the last reference to a font by now. Such a font locks the fonts as it goes away, so this is
        //     declared before the lock.
        let mut other_fonts = Vec::new();
        let mut fonts = self.fonts.lock().expect("making a font does not panic");
        let mut found = None;
        // A font that another thread is destroying cannot be referenced any more, and a new font replaces it.
        fonts.find(hash, |(font_hash, font)| {
            if *font_hash == hash
                && let Some(font) = font.upgrade()
            {
                if font.facts().request.is_same_cached_font(request) {
                    found = Some(font);
                } else {
                    other_fonts.push(font);
                }
            }
            found.is_some()
        });
        if let Some(font) = found {
            return font;
        }
        let font = Font::new(self.clone(), request);
        fonts.insert_unique(hash, (hash, Arc::downgrade(&font)), |(hash, _)| *hash);
        drop(fonts);

        // SAFETY: The process keeps the reference that it is given, and gives up the one to the font that it returns,
        //         which is released without a lock, because releasing it can destroy the font and its typeface.
        unsafe {
            let oldest_font = ladybird_gfx_process_keep_recent_font(Arc::into_raw(font.clone()).cast());
            if !oldest_font.is_null() {
                drop(Arc::from_raw(oldest_font.cast::<Font>()));
            }
        }
        font
    }

    /// A font that is being destroyed leaves the fonts of its typeface. An invisible font was never among them, and a
    /// newer font can be there for the same request.
    pub(crate) fn forget_font(&self, font: &Font) {
        let hash = font.facts().request.cache_hash();
        let mut fonts = self.fonts.lock().expect("making a font does not panic");
        if let Ok(entry) = fonts.find_entry(hash, |(_, cached)| ptr::eq(cached.as_ptr(), font)) {
            entry.remove();
        }
    }
}

/// Makes a typeface, whose reference the caller gets. Returns null if the font data has no face that loads, and then
/// writes why to `error`.
///
/// # Safety
/// The request must keep the contract of `Typeface::load`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeface_rust_load(
    request: &FfiTypefaceRequest,
    error: &mut Span<'static, u8>,
) -> *const Typeface {
    // SAFETY: Guaranteed by the caller.
    match unsafe { Typeface::load(request) } {
        Ok(typeface) => Arc::into_raw(typeface),
        Err(reason) => {
            *error = Span::new(reason.as_bytes());
            ptr::null()
        }
    }
}

/// # Safety
/// `typeface` must be a live typeface.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeface_rust_ref(typeface: *const Typeface) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Arc::increment_strong_count(typeface) };
}

/// # Safety
/// The caller must give up a reference to the typeface.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeface_rust_unref(typeface: *const Typeface) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Arc::decrement_strong_count(typeface) };
}

/// The font of the typeface that the request asks for, whose reference the caller gets.
///
/// # Safety
/// `typeface` must be a live typeface.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typeface_rust_font(typeface: *const Typeface, request: &FfiFontRequest) -> *const Font {
    // SAFETY: Guaranteed by the caller, whose reference this does not release.
    let typeface = ManuallyDrop::new(unsafe { Arc::from_raw(typeface) });
    Arc::into_raw(typeface.font(request))
}
