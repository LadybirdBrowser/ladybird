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
use crate::path::geometry::PathGeometry;
use ak::{Span, Utf16FlyString};
use hashbrown::HashTable;
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr::{self, NonNull};
use std::sync::{Arc, Mutex, Weak};

unsafe extern "C" {
    fn ladybird_gfx_font_data_backing_reference(backing: *const c_void);
    fn ladybird_gfx_font_data_backing_release(backing: *const c_void);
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
    /// The `Gfx::Typeface::FontDataBacking` that keeps the font data alive, with a reference that the typeface takes
    /// over.
    pub backing: *const c_void,
    /// The font data that has the face.
    pub font_data: Span<'static, u8>,
    pub ttc_index: u32,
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

/// A reference to a `Gfx::Typeface::FontDataBacking`.
pub(crate) struct FontDataBacking(pub(crate) NonNull<c_void>);

// SAFETY: References to a backing are counted atomically, and nothing changes the font data that it keeps alive.
unsafe impl Send for FontDataBacking {}
// SAFETY: See the Send implementation above.
unsafe impl Sync for FontDataBacking {}

impl Clone for FontDataBacking {
    fn clone(&self) -> Self {
        // SAFETY: This has a reference to the backing.
        unsafe { ladybird_gfx_font_data_backing_reference(self.0.as_ptr()) };
        Self(self.0)
    }
}

impl Drop for FontDataBacking {
    fn drop(&mut self) {
        // SAFETY: This owns the reference that it releases.
        unsafe { ladybird_gfx_font_data_backing_release(self.0.as_ptr()) };
    }
}

/// The designs of the system UI font that CSS can name: a `Gfx::SystemUIFontKind`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SystemUiFontKind {
    System,
    Serif,
    Monospace,
    Rounded,
}

impl SystemUiFontKind {
    /// Another process can give any number.
    #[allow(
        dead_code,
        reason = "only the copies of the crate that have `system_fonts` call this"
    )]
    pub(crate) fn from_repr(kind: u8) -> Option<Self> {
        [Self::System, Self::Serif, Self::Monospace, Self::Rounded]
            .into_iter()
            .find(|&known| known as u8 == kind)
    }
}

/// What another process makes the typeface of a platform font from.
#[allow(dead_code, reason = "only CoreText gives fonts without their data")]
pub(crate) enum PlatformFontIdentity {
    SystemUi(SystemUiFontKind),
    PostScriptName(String),
}

/// A font that the platform gives without its font data. HarfBuzz reads its tables through the platform.
///
/// NB: Every copy of the crate calls the font through its vtable, which is in LibGfx's copy.
pub(crate) trait PlatformFont: Send + Sync {
    fn identity(&self) -> &PlatformFontIdentity;
    /// The object of the platform that rasterizers draw with, which this keeps alive: a `CTFontRef`.
    fn as_raw(&self) -> *const c_void;
    /// Calls `visit` with each glyph and its outline at a size and variations, in pixels with its origin on the
    /// baseline. Returns false, before any call, if the platform does not make a font of them.
    fn visit_glyph_outlines(
        &self,
        pixel_size: f32,
        variations: &[FfiVariationAxis],
        glyph_ids: &[u16],
        visit: &mut dyn FnMut(u16, &PathGeometry),
    ) -> bool;
}

/// What a typeface keeps alive for as long as it uses the font data or the HarfBuzz face.
enum Source {
    FontData(FontDataBacking),
    #[allow(dead_code, reason = "only CoreText gives fonts without their data")]
    Platform(Arc<dyn PlatformFont>),
}

/// What a typeface answers about itself, which C++ reads in place. Only the data of the rasterizer ever changes.
#[repr(C)]
pub struct TypefaceFacts<'a> {
    pub id: TypefaceId,
    /// The `Gfx::Typeface::FontDataBacking` of the font data, or the `CTFontRef` of a typeface without font data. The
    /// typeface owns a reference to it.
    pub source: *const c_void,
    /// Empty if the platform gives the font without its data.
    pub font_data: Span<'a, u8>,
    pub ttc_index: u32,
    pub has_system_font_identifier: bool,
    pub system_font_identifier: FfiSystemFontIdentifier,
    pub rasterizer_data: RasterizerData,
    /// The immutable `hb_face_t`, which the typeface owns.
    pub harfbuzz_face: HarfBuzzFace,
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
    // NB: The face in the facts can read what the source keeps alive, so the source goes last.
    source: Source,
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
    /// The pointers of the request must be what their fields say, and the backing must keep the font data alive and
    /// unchanged.
    pub(crate) unsafe fn load(request: &FfiTypefaceRequest) -> Result<Arc<Self>, &'static str> {
        let backing = FontDataBacking(NonNull::new(request.backing.cast_mut()).expect("font data has a backing"));
        let face = face::load(request.font_data.as_slice(), request.ttc_index)?;
        Ok(Self::new(
            Source::FontData(backing),
            request.font_data,
            request.ttc_index,
            face,
            None,
            request.system_font_identifier.copied(),
        ))
    }

    /// The typeface of a font that comes without its font data, and of the face that reads its tables. With a style that
    /// the platform picked the font for, the typeface answers with that style, whatever its tables say.
    #[allow(dead_code, reason = "only CoreText gives fonts without their data")]
    pub(crate) fn of_platform_font(
        font: Arc<dyn PlatformFont>,
        face: HarfBuzzFace,
        fixed_style: Option<FfiFaceStyle>,
        system_font_identifier: Option<FfiSystemFontIdentifier>,
    ) -> Arc<Self> {
        Self::new(
            Source::Platform(font),
            Span::default(),
            0,
            face,
            fixed_style,
            system_font_identifier,
        )
    }

    fn new(
        source: Source,
        font_data: Span<'static, u8>,
        ttc_index: u32,
        face: HarfBuzzFace,
        fixed_style: Option<FfiFaceStyle>,
        system_font_identifier: Option<FfiSystemFontIdentifier>,
    ) -> Arc<Self> {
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
        let (declared_style, axes) = match fixed_style {
            Some(style) => (style, Box::default()),
            None => {
                let head = face.table(tag(*b"head"));
                (face::read_declared_style(head.reader(), os2.reader()), axes)
            }
        };
        let vertical_metrics = face::read_vertical_metrics(&face, os2.reader());
        let bounding_box = face::read_bounding_box(&face, units_per_em);
        let is_symbol_font = face::has_windows_symbol_encoding(face.table(tag(*b"cmap")).reader());
        let has_hvgl_table = face.has_table(tag(*b"hvgl"));
        Arc::new(Self {
            facts: TypefaceFacts {
                id: TypefaceId(ladybird_gfx_process_next_typeface_id()),
                source: match &source {
                    Source::FontData(backing) => backing.0.as_ptr(),
                    Source::Platform(font) => font.as_raw(),
                },
                font_data,
                ttc_index,
                has_system_font_identifier: system_font_identifier.is_some(),
                system_font_identifier: system_font_identifier.unwrap_or_default(),
                rasterizer_data: RasterizerData::default(),
                harfbuzz_face: face,
                family,
                vertical_metrics,
                glyph_count,
                units_per_em,
                bounding_box,
                style: face::style_for_variations(declared_style, &axes, &[]),
                is_symbol_font,
                has_weight_axis,
                has_slope_axis,
                has_hvgl_table,
            },
            declared_style,
            axes,
            family_contains_emoji,
            fonts: Mutex::default(),
            source,
        })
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
        &self.facts.harfbuzz_face
    }

    /// The font of the platform, for a typeface that comes without font data.
    pub(crate) fn platform_font(&self) -> Option<&Arc<dyn PlatformFont>> {
        match &self.source {
            Source::FontData(_) => None,
            Source::Platform(font) => Some(font),
        }
    }

    /// What keeps the font data alive, for a typeface that has font data.
    #[cfg(all(feature = "core-text", not(test)))]
    pub(crate) fn font_data_backing(&self) -> Option<&FontDataBacking> {
        match &self.source {
            Source::FontData(backing) => Some(backing),
            Source::Platform(_) => None,
        }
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
            let has_table = |name| self.face().has_table(tag(name));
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

/// What another process makes a typeface without font data from. Returns whether that is the PostScript name of the font,
/// which this writes to `postscript_name`. Otherwise, this writes the design of the system UI font.
#[unsafe(no_mangle)]
pub extern "C" fn typeface_rust_platform_font_identity<'a>(
    typeface: &'a Typeface,
    postscript_name: &mut Span<'a, u8>,
    system_ui_font_kind: &mut SystemUiFontKind,
) -> bool {
    let font = typeface.platform_font().expect("the typeface has no font data");
    match font.identity() {
        PlatformFontIdentity::PostScriptName(name) => {
            *postscript_name = Span::new(name.as_bytes());
            true
        }
        PlatformFontIdentity::SystemUi(kind) => {
            *system_ui_font_kind = *kind;
            false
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
