/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::face::FfiFaceStyle;
use crate::face_font::{FaceFontRequest, PendingFaceFont, RenderingTypeface};
use crate::font_capitals::{self, SmallCapsSynthesis, SmallCapsVariant};
use crate::font_database::FontDatabase;
use crate::font_metrics::{self, FfiFontPixelMetrics};
use crate::harfbuzz::{HarfBuzzFont, HbFont};
use crate::math_table::MathData;
use crate::text_shaping::TEXT_SHAPING_RESOLUTION;
use crate::typeface::{FontSynthesisRequest, RasterizerData, Typeface};
use ak::unicode_utils::{code_point_at, code_unit_length_for_code_point};
use ak::{FastHasher, Span};
use std::borrow::Cow;
use std::ffi::c_void;
use std::hash::Hasher;
use std::sync::{Arc, Mutex};

unsafe extern "C" {
    fn ladybird_gfx_single_nfc_character(text: *const u16, length: usize) -> u32;
    fn ladybird_gfx_emoji_presentation_for_code_point(
        code_point: u32,
        next_code_point: u32,
        has_next_code_point: bool,
        code_point_after_next: u32,
        has_code_point_after_next: bool,
    ) -> u8;
}

/// The box every glyph of a face fits in, as its `head` table records it: in font units from a glyph's origin, with y
/// pointing up.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoundingBoxInFontUnits {
    pub x_min: i16,
    pub y_min: i16,
    pub x_max: i16,
    pub y_max: i16,
    pub units_per_em: u16,
}

impl BoundingBoxInFontUnits {
    fn is_empty(&self) -> bool {
        self.x_min >= self.x_max || self.y_min >= self.y_max || self.units_per_em == 0
    }
}

/// A `Gfx::FontSynthesis`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FfiFontSynthesis {
    pub bold: bool,
    pub oblique_angle: f32,
    /// A `Gfx::SmallCapsVariant`: the case mapping the font shapes text with, as a [`CaseMapping`].
    pub small_caps: u8,
    /// A `Gfx::CaseLanguage`: the language of that case mapping, as a [`CaseLanguage`].
    pub case_language: u8,
    /// Whether the font may synthesize small capitals that font-variant-caps asks for and its face lacks.
    pub allows_small_caps: bool,
}

impl Default for FfiFontSynthesis {
    fn default() -> Self {
        Self {
            bold: false,
            oblique_angle: 0.0,
            small_caps: 0,
            case_language: 0,
            allows_small_caps: true,
        }
    }
}

/// The metrics that a font has in place of those of its face, as fractions of its size. NaN leaves a metric as it is.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FfiFontMetricsOverrides {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
}

/// A `Gfx::FontPaletteOverride`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FfiFontPaletteOverride {
    pub index: u16,
    pub color: u32,
}

/// What a font is asked of its typeface with. Every font keeps its own, whose lists it owns.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiFontRequest<'a> {
    pub point_size: f32,
    /// Whether the font stands in for one that is still loading, whose glyphs draw nothing.
    pub is_invisible: bool,
    pub palette_index: u16,
    pub synthesis: FfiFontSynthesis,
    pub metrics_overrides: FfiFontMetricsOverrides,
    /// Sorted by tag.
    pub variations: Span<'a, FfiVariationAxis>,
    pub features: Span<'a, FfiShapeFeature>,
    pub palette_overrides: Span<'a, FfiFontPaletteOverride>,
}

impl FfiFontRequest<'_> {
    /// The request for a font at a size and nothing else.
    pub(crate) fn at_size(point_size: f32) -> Self {
        Self {
            point_size,
            is_invisible: false,
            palette_index: 0,
            synthesis: FfiFontSynthesis::default(),
            metrics_overrides: FfiFontMetricsOverrides {
                ascent: f32::NAN,
                descent: f32::NAN,
                line_gap: f32::NAN,
            },
            variations: Span::default(),
            features: Span::default(),
            palette_overrides: Span::default(),
        }
    }

    /// The request for the font that draws the emphasis marks of text at half its size, or none where that is the same
    /// request, as half of zero is zero.
    fn for_emphasis_marks(&self) -> Option<Self> {
        let point_size = self.point_size / 2.0;
        (point_size.to_bits() != self.point_size.to_bits()).then_some(Self { point_size, ..*self })
    }

    /// Everything that tells the cached fonts of a typeface apart. Sizes and values go by their bits, so that a request
    /// with a NaN finds its font again.
    fn cache_key(&self) -> impl Iterator<Item = u32> {
        let (synthesis, overrides) = (&self.synthesis, &self.metrics_overrides);
        let (variations, features) = (self.variations.as_slice(), self.features.as_slice());
        [
            self.point_size.to_bits(),
            self.palette_index.into(),
            u32::from_ne_bytes([
                synthesis.bold.into(),
                synthesis.small_caps,
                synthesis.case_language,
                synthesis.allows_small_caps.into(),
            ]),
            synthesis.oblique_angle.to_bits(),
            overrides.ascent.to_bits(),
            overrides.descent.to_bits(),
            overrides.line_gap.to_bits(),
            variations.len() as u32,
            features.len() as u32,
        ]
        .into_iter()
        .chain(
            variations
                .iter()
                .flat_map(|axis| [u32::from_ne_bytes(axis.tag), axis.value.to_bits()]),
        )
        .chain(features.iter().flat_map(|feature| {
            let flags =
                u32::from(feature.set_by_feature_settings) | u32::from(feature.requested_by_font_variant_caps) << 1;
            [u32::from_ne_bytes(feature.tag), feature.value, flags]
        }))
        .chain(
            self.palette_overrides
                .as_slice()
                .iter()
                .flat_map(|palette_override| [palette_override.index.into(), palette_override.color]),
        )
    }

    // NB: Another copy of this crate can look the font up, so the hash must not depend on a seed of this copy.
    pub(crate) fn cache_hash(&self) -> u64 {
        let mut hasher = FastHasher::default();
        self.cache_key().for_each(|word| hasher.write_u32(word));
        hasher.finish()
    }

    pub(crate) fn is_same_cached_font(&self, other: &FfiFontRequest) -> bool {
        self.cache_key().eq(other.cache_key())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(transparent)]
pub struct FontId(pub u64);

/// What a font answers about itself, which C++ reads in place. Only the data of the rasterizer ever changes.
#[repr(C)]
pub struct FontFacts<'a> {
    pub id: FontId,
    pub typeface: *const Typeface,
    /// The immutable `hb_font_t`, which the font owns.
    pub harfbuzz_font: *mut c_void,
    pub request: FfiFontRequest<'a>,
    pub metrics: FfiFontPixelMetrics,
    pub pixel_size: f32,
    /// The style of the face with the variations of the font.
    pub style: FfiFaceStyle,
    /// How far a synthetic oblique moves each point of a glyph along the line, per unit of its height above the
    /// baseline. Zero for a font that is not slanted synthetically.
    pub synthetic_slant: f32,
    pub rasterizer_data: RasterizerData,
}

/// A font, which is always in an `Arc`. A pointer to one is a `Gfx::Font` of C++.
// NB: Layout threads read every font while they count references to it. The alignment puts the reference counts in
//     front of the font on a cache line of their own, so counting does not evict what the readers read.
/// cbindgen:no-export
#[repr(C, align(128))]
pub struct Font {
    /// The lists of the request are boxes of the font, which it frees when it goes away.
    facts: FontFacts<'static>,
    math_data: std::sync::OnceLock<Box<MathData>>,
    // What the font answers about itself that text chunking asks for every character: whether it is an emoji font,
    // and whether it has a glyph for U+0020 SPACE. Each is unknown until first asked.
    is_emoji_font: LazyVerdict,
    contains_space_glyph: LazyVerdict,
    small_caps_synthesis: SmallCapsSynthesis,
    /// The fonts that draw the letters of `small_caps_synthesis`, one for the case mapping of each language, each made
    /// on first use.
    synthetic_small_caps_variants: std::sync::OnceLock<Box<[std::sync::OnceLock<FontHandle>; CaseLanguage::COUNT]>>,
    /// The font that draws the emphasis marks of text in this font, made on first use. None where that is this font,
    /// which must not keep itself alive.
    emphasis_mark_variant: std::sync::OnceLock<Option<FontHandle>>,
    harfbuzz_font: HarfBuzzFont,
    typeface: Arc<Typeface>,
}

impl Font {
    /// A new font of the typeface, which answers the request.
    pub(crate) fn new(typeface: Arc<Typeface>, request: &FfiFontRequest) -> Arc<Self> {
        const POINTS_PER_INCH: f32 = 72.0;
        const DEFAULT_DPI: f32 = 96.0;

        let variations = request.variations.as_slice();
        let features = request.features.as_slice();
        let synthesis = request.synthesis;
        let pixel_size = request.point_size * (DEFAULT_DPI / POINTS_PER_INCH);
        // NB: HarfBuzz slants the glyph outlines and extents it reports, so that text is measured as it's drawn.
        let synthetic_slant = if synthesis.oblique_angle != 0.0 {
            ak::math::tan(synthesis.oblique_angle * std::f32::consts::PI / 180.0)
        } else {
            0.0
        };
        let harfbuzz_font = typeface.face().font(pixel_size, variations, synthetic_slant);

        let mut metrics = font_metrics::pixel_metrics(&typeface, &harfbuzz_font, pixel_size);
        let overrides = &request.metrics_overrides;
        for (metric, override_) in [
            (&mut metrics.ascent, overrides.ascent),
            (&mut metrics.descent, overrides.descent),
            (&mut metrics.line_gap, overrides.line_gap),
        ] {
            if !override_.is_nan() {
                *metric = override_ * pixel_size;
            }
        }

        let small_caps_synthesis = if CaseMapping::from_raw(synthesis.small_caps) == CaseMapping::None {
            font_capitals::small_caps_synthesis(&typeface, features, synthesis.allows_small_caps)
        } else {
            SmallCapsSynthesis::None
        };
        Arc::new(Self {
            facts: FontFacts {
                id: FontId(ladybird_gfx_process_next_font_id()),
                typeface: Arc::as_ptr(&typeface),
                harfbuzz_font: harfbuzz_font.as_ptr().cast(),
                request: FfiFontRequest {
                    variations: Span::from_box(variations.into()),
                    features: Span::from_box(features.into()),
                    palette_overrides: Span::from_box(request.palette_overrides.as_slice().into()),
                    ..*request
                },
                metrics,
                pixel_size,
                style: typeface.style_for_variations(variations),
                synthetic_slant,
                rasterizer_data: RasterizerData::default(),
            },
            math_data: Default::default(),
            is_emoji_font: LazyVerdict::default(),
            contains_space_glyph: LazyVerdict::default(),
            small_caps_synthesis,
            synthetic_small_caps_variants: Default::default(),
            emphasis_mark_variant: Default::default(),
            harfbuzz_font,
            typeface,
        })
    }

    /// The facts, whose lists are lent no longer than the font is.
    pub(crate) fn facts(&self) -> &FontFacts<'_> {
        &self.facts
    }

    pub fn typeface(&self) -> &Typeface {
        &self.typeface
    }

    fn is_emoji_font(&self) -> bool {
        self.is_emoji_font
            .get(|| self.typeface.is_emoji_font(&self.harfbuzz_font))
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        if !self.facts.request.is_invisible {
            self.typeface.forget_font(self);
        }
        let request = &self.facts.request;
        // SAFETY: `new` made these spans from boxes, and nothing reads them after this.
        unsafe {
            drop(request.variations.into_box());
            drop(request.features.into_box());
            drop(request.palette_overrides.into_box());
        }
    }
}

/// Whether the font is an emoji font.
#[unsafe(no_mangle)]
pub extern "C" fn font_rust_is_emoji_font(font: &Font) -> bool {
    font.is_emoji_font()
}

/// # Safety
/// `font` must be a live font.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_rust_ref(font: *const Font) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Arc::increment_strong_count(font) };
}

/// # Safety
/// The caller must give up a reference to the font.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_rust_unref(font: *const Font) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Arc::decrement_strong_count(font) };
}

/// Mirrors `Gfx::SmallCapsVariant`: how a font maps the case of the text it shapes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaseMapping {
    None,
    Uppercase,
    Lowercase,
}

impl CaseMapping {
    pub(crate) fn from_raw(raw: u8) -> Self {
        match raw {
            1 => Self::Uppercase,
            2 => Self::Lowercase,
            _ => Self::None,
        }
    }
}

/// Mirrors `Gfx::CaseLanguage`: the languages whose case mapping differs from that of other text, for the small
/// capitals of text in them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CaseLanguage {
    #[default]
    Default,
    Turkic,
    Lithuanian,
    Greek,
    Armenian,
}

impl CaseLanguage {
    const COUNT: usize = 5;

    pub(crate) fn from_raw(raw: u8) -> Self {
        match raw {
            1 => Self::Turkic,
            2 => Self::Lithuanian,
            3 => Self::Greek,
            4 => Self::Armenian,
            _ => Self::Default,
        }
    }

    /// The case mapping language of text whose language is the BCP 47 tag.
    pub fn from_tag(tag: &[u16]) -> Self {
        let primary = tag
            .split(|&unit| unit == u16::from(b'-') || unit == u16::from(b'_'))
            .next()
            .unwrap_or(&[]);
        let is = |subtag: &str| {
            primary.len() == subtag.len()
                && primary
                    .iter()
                    .zip(subtag.bytes())
                    .all(|(&unit, byte)| unit < 128 && (unit as u8).eq_ignore_ascii_case(&byte))
        };
        if is("tr") || is("az") {
            Self::Turkic
        } else if is("lt") {
            Self::Lithuanian
        } else if is("el") {
            Self::Greek
        } else if is("hy") {
            Self::Armenian
        } else {
            Self::Default
        }
    }

    /// The locale that the Unicode library maps the case of text in the language with.
    pub(crate) fn locale(self) -> Option<&'static [u16]> {
        const TURKISH: [u16; 2] = [b't' as u16, b'r' as u16];
        const LITHUANIAN: [u16; 2] = [b'l' as u16, b't' as u16];
        const GREEK: [u16; 2] = [b'e' as u16, b'l' as u16];
        const ARMENIAN: [u16; 2] = [b'h' as u16, b'y' as u16];
        match self {
            Self::Default => None,
            Self::Turkic => Some(&TURKISH),
            Self::Lithuanian => Some(&LITHUANIAN),
            Self::Greek => Some(&GREEK),
            Self::Armenian => Some(&ARMENIAN),
        }
    }
}

impl SmallCapsSynthesis {
    /// https://drafts.csswg.org/css-fonts-4/#font-variant-caps-prop
    /// "[...] when a user agent simulates small capitals, it must not attempt to simulate alternates for codepoints
    ///  which are considered caseless."
    fn applies_to(self, code_point: u32) -> bool {
        if self == Self::None {
            return false;
        }
        let takes_lowercase_letters = self != Self::UppercaseLetters;
        let takes_uppercase_letters = self != Self::LowercaseLetters;
        if code_point < 128 {
            let byte = code_point as u8;
            return (takes_lowercase_letters && byte.is_ascii_lowercase())
                || (takes_uppercase_letters && byte.is_ascii_uppercase());
        }
        let Some(character) = char::from_u32(code_point) else {
            return false;
        };
        (takes_lowercase_letters && !character.to_uppercase().eq(std::iter::once(character)))
            || (takes_uppercase_letters && !character.to_lowercase().eq(std::iter::once(character)))
    }
}

/// A yes or no answer that never changes, asked for once: zero until then.
#[derive(Default)]
struct LazyVerdict(std::sync::atomic::AtomicU8);

impl LazyVerdict {
    const NO: u8 = 1;
    const YES: u8 = 2;

    fn get(&self, ask: impl FnOnce() -> bool) -> bool {
        use std::sync::atomic::Ordering;
        match self.0.load(Ordering::Relaxed) {
            Self::NO => false,
            Self::YES => true,
            _ => {
                let answer = ask();
                self.0
                    .store(if answer { Self::YES } else { Self::NO }, Ordering::Relaxed);
                answer
            }
        }
    }
}

// SAFETY: Everything the font answers with is fixed at construction: its facts, and the font tables that the glyph
// queries read through HarfBuzz. The font's lazily filled members are each internally synchronized, and C++ publishes the
// data of the rasterizer atomically. The HarfBuzz font is immutable before the font is shared, and HarfBuzz lets any
// number of threads shape with, measure and draw from an immutable font at once, since it loads the tables and shaping
// data it keeps on first use with atomic operations.
unsafe impl Send for Font {}
// SAFETY: See the Send implementation above.
unsafe impl Sync for Font {}

#[derive(Clone)]
pub struct FontHandle(Arc<Font>);

impl FontHandle {
    pub(crate) fn new(font: Arc<Font>) -> Self {
        Self(font)
    }

    pub(crate) fn into_arc(self) -> Arc<Font> {
        self.0
    }

    /// The `Gfx::Font` with the reference of the handle, which the caller takes over.
    pub fn into_raw(self) -> *const c_void {
        Arc::into_raw(self.0).cast()
    }

    /// A handle with a reference of its own.
    ///
    /// # Safety
    ///
    /// `raw` must point to a live `Gfx::Font`.
    pub unsafe fn retain(raw: *const c_void) -> Self {
        // SAFETY: Guaranteed by the caller.
        unsafe {
            Arc::increment_strong_count(raw.cast::<Font>());
            Self::adopt(raw)
        }
    }

    /// # Safety
    ///
    /// `raw` must point to a live `Gfx::Font` carrying one reference the caller gives up to the
    /// handle.
    pub unsafe fn adopt(raw: *const c_void) -> Self {
        assert!(!raw.is_null(), "Gfx::Font pointer must not be null");
        // SAFETY: Guaranteed by the caller.
        Self(unsafe { Arc::from_raw(raw.cast()) })
    }

    #[inline]
    pub fn id(&self) -> FontId {
        self.0.facts.id
    }

    #[inline]
    pub fn facts(&self) -> &FontFacts<'_> {
        self.0.facts()
    }

    /// None where the face records no box or an empty one, as bitmap-only faces do.
    pub fn bounding_box_of_all_glyphs(&self) -> Option<BoundingBoxInFontUnits> {
        Some(self.0.typeface.facts().bounding_box).filter(|bounding_box| !bounding_box.is_empty())
    }

    #[inline]
    pub fn as_raw(&self) -> *const c_void {
        Arc::as_ptr(&self.0).cast()
    }

    pub fn is_emoji_font(&self) -> bool {
        self.0.is_emoji_font()
    }

    /// Whether the font stands in for one that is still loading, whose glyphs draw nothing.
    #[inline]
    pub fn is_invisible(&self) -> bool {
        self.0.facts.request.is_invisible
    }

    pub fn typeface(&self) -> &Arc<Typeface> {
        &self.0.typeface
    }

    pub fn horizontal_advance_of_code_point(&self, code_point: u32) -> Option<f32> {
        let font = &self.0.harfbuzz_font;
        let glyph = font.nominal_glyph(code_point)?;
        Some(font.horizontal_advance(glyph) as f32 / TEXT_SHAPING_RESOLUTION)
    }

    pub fn vertical_advance_of_code_point(&self, code_point: u32) -> Option<f32> {
        let font = &self.0.harfbuzz_font;
        let glyph = font.nominal_glyph(code_point)?;
        // NB: HarfBuzz measures vertical advances downwards as negative.
        Some(font.vertical_advance(glyph).unsigned_abs() as f32 / TEXT_SHAPING_RESOLUTION)
    }

    pub fn glyph_width(&self, code_point: u32) -> f32 {
        let mut utf16 = [0u16; 2];
        let encoded = char::from_u32(code_point)
            .unwrap_or(char::REPLACEMENT_CHARACTER)
            .encode_utf16(&mut utf16);
        crate::text_layout::shaped_text_width(
            self,
            encoded,
            crate::text_layout::TextType::Common,
            0.0,
            0.0,
            crate::text_layout::JoiningContext::default(),
            false,
            crate::text_layout::ShapingLanguage::default(),
        )
    }

    /// The glyph that the font has for a code point, or zero if it has none.
    pub fn glyph_id_for_code_point(&self, code_point: u32) -> u32 {
        // A cmap can name a glyph that the face does not have. Such a code point has no glyph.
        self.0
            .harfbuzz_font
            .nominal_glyph(code_point)
            .filter(|&glyph_id| glyph_id < self.0.typeface.facts().glyph_count)
            .unwrap_or(0)
    }

    pub fn contains_glyph(&self, code_point: u32) -> bool {
        let ask = || self.glyph_id_for_code_point(code_point) > 0;
        if code_point == u32::from(' ') {
            return self.0.contains_space_glyph.get(ask);
        }
        ask()
    }

    /// The advance of the text shaped as a whole, without any spacing.
    pub fn measure_text_width(&self, text: &[u16]) -> f32 {
        crate::text_shaping::measure_utf16_text_width(self, text)
    }

    /// Whether the font may hand some letters to a synthetic small caps variant.
    #[inline]
    pub fn synthesizes_small_caps(&self) -> bool {
        self.0.small_caps_synthesis != SmallCapsSynthesis::None
    }

    /// Whether the font hands the code point to its synthetic small caps variant.
    #[inline]
    pub fn draws_as_synthetic_small_capital(&self, code_point: u32) -> bool {
        self.0.small_caps_synthesis.applies_to(code_point)
    }

    /// The font that draws the code point of text in the language as a small capital, if this font draws it with one.
    pub fn synthetic_small_caps_variant_for(&self, code_point: u32, language: CaseLanguage) -> Option<&FontHandle> {
        if !self.draws_as_synthetic_small_capital(code_point) {
            return None;
        }
        let variants = self.0.synthetic_small_caps_variants.get_or_init(Default::default);
        Some(variants[language as usize].get_or_init(|| {
            let request: FfiFontRequest = self.facts().request;
            let variant = SmallCapsVariant::of(&self.0.typeface, self.shape_features());
            FontHandle(self.0.typeface.font(&FfiFontRequest {
                point_size: request.point_size * variant.font_size_multiplier,
                features: Span::new(&variant.features),
                synthesis: FfiFontSynthesis {
                    small_caps: variant.case_mapping as u8,
                    case_language: language as u8,
                    ..request.synthesis
                },
                ..request
            }))
        }))
    }

    /// https://drafts.csswg.org/css-text-decor-4/#text-emphasis-style-property
    /// The font that draws the emphasis marks of text in this font.
    // NB: The marks of a text are drawn at half its font size.
    pub fn emphasis_mark_variant(&self) -> &FontHandle {
        let make = || {
            Some(FontHandle(
                self.0.typeface.font(&self.facts().request.for_emphasis_marks()?),
            ))
        };
        self.0.emphasis_mark_variant.get_or_init(make).as_ref().unwrap_or(self)
    }

    /// https://drafts.csswg.org/css-fonts-4/#invisible-fallback
    /// An anonymous face with the selected face's metrics and no ink.
    fn invisible_variant(&self) -> FontHandle {
        FontHandle(self.0.typeface.font(&FfiFontRequest {
            is_invisible: true,
            ..self.facts().request
        }))
    }

    /// The case mapping the font shapes text with, as a small caps variant does, and the language of that mapping.
    #[inline]
    pub(crate) fn case_mapping(&self) -> (CaseMapping, CaseLanguage) {
        let synthesis = &self.facts().request.synthesis;
        (
            CaseMapping::from_raw(synthesis.small_caps),
            CaseLanguage::from_raw(synthesis.case_language),
        )
    }

    /// The font's immutable HarfBuzz font, which lives as long as the handle.
    #[inline]
    pub(crate) fn harfbuzz_font(&self) -> *mut HbFont {
        self.0.harfbuzz_font.as_ptr()
    }

    #[inline]
    pub(crate) fn math_data_cell(&self) -> &std::sync::OnceLock<Box<MathData>> {
        &self.0.math_data
    }

    /// The OpenType features the font is shaped with.
    #[inline]
    pub(crate) fn shape_features(&self) -> &[FfiShapeFeature] {
        self.facts().request.features.as_slice()
    }
}

impl PartialEq for FontHandle {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for FontHandle {}

impl std::hash::Hash for FontHandle {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id().hash(state);
    }
}

impl std::fmt::Debug for FontHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("FontHandle").field(&self.id()).finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EmojiPresentation {
    pub is_emoji: bool,
    pub forced: bool,
}

/// The presentation `code_point` takes, given the code point after it and the one after that, which can make it the
/// start of an emoji sequence.
pub fn emoji_presentation_for_code_point(
    code_point: u32,
    next_code_point: Option<u32>,
    code_point_after_next: Option<u32>,
) -> EmojiPresentation {
    // SAFETY: The lookup reads only immutable Unicode tables.
    let encoded = unsafe {
        ladybird_gfx_emoji_presentation_for_code_point(
            code_point,
            next_code_point.unwrap_or(0),
            next_code_point.is_some(),
            code_point_after_next.unwrap_or(0),
            code_point_after_next.is_some(),
        )
    };
    EmojiPresentation {
        is_emoji: encoded & 1 != 0,
        forced: encoded & 2 != 0,
    }
}

unsafe extern "C" {
    // The process-wide state this crate is not allowed to hold; see `LibGfx/RustProcessState.cpp`.
    safe fn ladybird_gfx_process_next_font_id() -> u64;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FfiVariationAxis {
    pub tag: [u8; 4],
    pub value: f32,
}

/// A `Gfx::ShapeFeature`: an OpenType feature tag, its value, whether font-feature-settings set it, and whether
/// font-variant-caps asks for it.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct FfiShapeFeature {
    pub tag: [u8; 4],
    pub value: u32,
    pub set_by_feature_settings: bool,
    pub requested_by_font_variant_caps: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingFontState {
    Invisible,
    Visible,
    /// The display period of the face is over. Only a live lookup still asks for such a face.
    Failed,
}

/// Asks the document for the load of the face with a number, and gives the period of the face, or None for a face that
/// is gone.
type PendingFaceResolver<'a> = &'a dyn Fn(u64) -> Option<PendingFontState>;

/// A range of code points, with both of its ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnicodeRange {
    pub first: u32,
    pub last: u32,
}

/// One entry of a frozen cascade, in the order the lookup visits it.
struct FrozenEntry {
    is_generic: bool,
    /// The font this entry contributes, or `None` for a face still waiting on its load.
    font: Option<FontHandle>,
    /// The entry's `unicode-range` as an index range into [`FrozenFontList::ranges`]. An empty
    /// slice means the entry covers every code point.
    ranges: std::ops::Range<usize>,
    /// The union of `ranges`, so a code point outside it is rejected without a scan.
    enclosing: UnicodeRange,
    /// Set for a face that is still loading: the number the document knows it by, which is the
    /// same in every cascade, and which `font-display` period it is in.
    pending: Option<(u64, PendingFontState)>,
    pending_font: Option<Box<PendingFaceFont>>,
    /// Set once a render pass has wanted this face, so the document requests its load only once
    /// per frozen cascade.
    wanted: std::sync::atomic::AtomicBool,
    /// The font a pending face's load filled in, after which the entry selects exactly as a loaded
    /// face's would. A cascade keeps its identity across the load, so the styles naming it stay
    /// the same and only what reads its fonts runs again.
    loaded: std::sync::OnceLock<FontHandle>,
    /// The number of the fill that gave the entry its loaded font. See [`LAST_FONT_FILL`].
    loaded_by_fill: std::sync::atomic::AtomicU64,
}

/// An entry as it selects now: its own font or the one a load filled in, and whether it still
/// waits on a load.
#[derive(Clone, Copy)]
struct EntrySelection<'a> {
    is_generic: bool,
    font: Option<&'a FontHandle>,
    pending: Option<(u64, PendingFontState)>,
    ranges: &'a [UnicodeRange],
}

/// How a cascade asks for a font no listed family covers. The request of the cascade decides it rather than its fonts, so
/// a face finishing its load does not move it.
#[derive(Clone, Debug, PartialEq)]
pub struct SystemFallbackStyle {
    pub point_size: f32,
    pub style: FfiFaceStyle,
    /// The features the cascade's request asks of every font, which the system fallback font applies as well.
    pub features: Box<[FfiShapeFeature]>,
    /// Sorted by tag.
    pub variations: Box<[FfiVariationAxis]>,
    pub synthesis: FontSynthesisRequest,
}

/// The index of the first entry with a font and the ASCII code points it resolves, where one does.
type FirstFontAsciiCodePoints = Option<(usize, u128)>;

/// OPTIMIZATION: What text chunking asks of a cascade every time it starts, remembered for a fill generation without a
///               lock. The answer takes more than one word, so its header says when the words after it are being
///               written, and a read that finds the header moved under it counts as a miss. Only one thread at a time
///               writes; another keeps the answer it computed to itself.
#[derive(Default)]
struct FirstFontAsciiCodePointsMemo {
    /// The fill generation in the high half, and in the low half the bits below with the index of the entry.
    header: std::sync::atomic::AtomicU64,
    code_points: [std::sync::atomic::AtomicU64; 2],
}

impl FirstFontAsciiCodePointsMemo {
    const ANSWERED: u64 = 1 << 31;
    const WRITING: u64 = 1 << 30;
    const HAS_FIRST_FONT: u64 = 1 << 29;
    const ENTRY_INDEX_MASK: u64 = Self::HAS_FIRST_FONT - 1;

    fn answer_at(&self, generation: u32) -> Option<FirstFontAsciiCodePoints> {
        use std::sync::atomic::{Ordering, fence};
        let header = self.header.load(Ordering::Acquire);
        if header & (Self::ANSWERED | Self::WRITING) != Self::ANSWERED || (header >> 32) as u32 != generation {
            return None;
        }
        if header & Self::HAS_FIRST_FONT == 0 {
            return Some(None);
        }
        let low = self.code_points[0].load(Ordering::Relaxed);
        let high = self.code_points[1].load(Ordering::Relaxed);
        fence(Ordering::Acquire);
        if self.header.load(Ordering::Relaxed) != header {
            return None;
        }
        let index = (header & Self::ENTRY_INDEX_MASK) as usize;
        Some(Some((index, (u128::from(high) << 64) | u128::from(low))))
    }

    fn remember(&self, generation: u32, answer: FirstFontAsciiCodePoints) {
        use std::sync::atomic::{Ordering, fence};
        let header = self.header.load(Ordering::Relaxed);
        if header & Self::WRITING != 0
            || self
                .header
                .compare_exchange(header, header | Self::WRITING, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
        {
            return;
        }
        fence(Ordering::Release);
        let mut new_header = (u64::from(generation) << 32) | Self::ANSWERED;
        if let Some((index, code_points)) = answer {
            new_header |= Self::HAS_FIRST_FONT | (index as u64 & Self::ENTRY_INDEX_MASK);
            self.code_points[0].store(code_points as u64, Ordering::Relaxed);
            self.code_points[1].store((code_points >> 64) as u64, Ordering::Relaxed);
        }
        self.header.store(new_header, Ordering::Release);
    }
}

/// A font a cascade answered with, named by where the cascade keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RememberedFont {
    OwnFont(usize),
    FilledEntry(usize),
    SystemFallbackFont(usize),
}

impl RememberedFont {
    const INDEX_BITS: u32 = 7;
    const KIND_SHIFT: u32 = Self::INDEX_BITS;
    const PRESENTATION_SHIFT: u32 = Self::KIND_SHIFT + 2;
    const CODE_POINT_SHIFT: u32 = Self::PRESENTATION_SHIFT + 2;
    const INDEX_MASK: u32 = (1 << Self::INDEX_BITS) - 1;
    const KIND_OWN_FONT: u32 = 1;
    const KIND_FILLED_ENTRY: u32 = 2;
    const KIND_SYSTEM_FALLBACK_FONT: u32 = 3;

    fn presentation_bits(presentation: EmojiPresentation) -> u32 {
        u32::from(presentation.is_emoji) | u32::from(presentation.forced) << 1
    }

    /// The answer word of [`BeyondAsciiAnswers`]: the fill generation in the high half, and in the low half the code
    /// point, its presentation and the font. None for a font whose index does not fit.
    fn answer_word(self, generation: u32, code_point: u32, presentation: EmojiPresentation) -> Option<u64> {
        let (kind, index) = match self {
            Self::OwnFont(index) => (Self::KIND_OWN_FONT, index),
            Self::FilledEntry(index) => (Self::KIND_FILLED_ENTRY, index),
            Self::SystemFallbackFont(index) => (Self::KIND_SYSTEM_FALLBACK_FONT, index),
        };
        let index = u32::try_from(index).ok().filter(|index| *index <= Self::INDEX_MASK)?;
        let low = code_point << Self::CODE_POINT_SHIFT
            | Self::presentation_bits(presentation) << Self::PRESENTATION_SHIFT
            | kind << Self::KIND_SHIFT
            | index;
        Some(u64::from(generation) << 32 | u64::from(low))
    }

    /// The font an answer word remembers for `code_point` in `presentation`, if it remembers one found at `generation`.
    fn from_answer_word(word: u64, generation: u32, code_point: u32, presentation: EmojiPresentation) -> Option<Self> {
        let low = word as u32;
        if (word >> 32) as u32 != generation
            || low >> Self::CODE_POINT_SHIFT != code_point
            || (low >> Self::PRESENTATION_SHIFT) & 0b11 != Self::presentation_bits(presentation)
        {
            return None;
        }
        let index = (low & Self::INDEX_MASK) as usize;
        match (low >> Self::KIND_SHIFT) & 0b11 {
            Self::KIND_OWN_FONT => Some(Self::OwnFont(index)),
            Self::KIND_FILLED_ENTRY => Some(Self::FilledEntry(index)),
            Self::KIND_SYSTEM_FALLBACK_FONT => Some(Self::SystemFallbackFont(index)),
            _ => None,
        }
    }
}

const BEYOND_ASCII_ANSWER_SLOTS: usize = 512;
const MAX_REMEMBERED_SYSTEM_FALLBACK_FONTS: usize = 32;

/// OPTIMIZATION: What a cascade answered for the code points its ASCII cache does not take: other code points, and
///               ASCII ones in emoji or forced presentation. Each answer sits in the slot its code point maps to, and a
///               later answer for another code point there replaces it, so reading takes no lock. The fonts the system
///               fallback service answered with are kept here too, once each, so an answer can name them.
struct BeyondAsciiAnswers {
    words: [std::sync::atomic::AtomicU64; BEYOND_ASCII_ANSWER_SLOTS],
    system_fallback_fonts: [std::sync::OnceLock<FontHandle>; MAX_REMEMBERED_SYSTEM_FALLBACK_FONTS],
    system_fallback_font_appending: std::sync::Mutex<()>,
}

impl Default for BeyondAsciiAnswers {
    fn default() -> Self {
        Self {
            words: [const { std::sync::atomic::AtomicU64::new(0) }; BEYOND_ASCII_ANSWER_SLOTS],
            system_fallback_fonts: [const { std::sync::OnceLock::new() }; MAX_REMEMBERED_SYSTEM_FALLBACK_FONTS],
            system_fallback_font_appending: std::sync::Mutex::new(()),
        }
    }
}

impl BeyondAsciiAnswers {
    fn word_for(&self, code_point: u32, presentation: EmojiPresentation) -> &std::sync::atomic::AtomicU64 {
        let slot = (code_point ^ RememberedFont::presentation_bits(presentation) << 8) as usize;
        &self.words[slot % BEYOND_ASCII_ANSWER_SLOTS]
    }

    fn system_fallback_font_index(&self, font: &FontHandle) -> Option<usize> {
        self.system_fallback_fonts
            .iter()
            .map_while(std::sync::OnceLock::get)
            .position(|kept| kept == font)
    }

    /// The kept copy of a font the system fallback service answered with, keeping `font` if it is the first copy, or
    /// `font` itself back once there is no room left.
    fn keep_system_fallback_font(&self, font: FontHandle) -> Result<&FontHandle, FontHandle> {
        let _appending = self
            .system_fallback_font_appending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(index) = self.system_fallback_font_index(&font) {
            return Ok(self.system_fallback_fonts[index].get().expect("a found slot is filled"));
        }
        let Some(slot) = self.system_fallback_fonts.iter().find(|slot| slot.get().is_none()) else {
            return Err(font);
        };
        Ok(slot.get_or_init(|| font))
    }
}

/// A cascade list frozen at the moment the document published it: no caches to fill, no faces to
/// resolve, nothing to ask the document. Everything a render pass needs to pick a font for a code
/// point is here, and everything it decides that the document must act on is a number it leaves
/// behind for [`request_wanted_pending_faces`].
// NB: Aligned as FontEntry is, which keeps the reference counts off the line of the entry pointers every lookup reads.
#[repr(align(128))]
pub struct FrozenFontList {
    entries: Box<[FrozenEntry]>,
    fallback_entries: Box<[FrozenEntry]>,
    ranges: Box<[UnicodeRange]>,
    fallback_ranges: Box<[UnicodeRange]>,
    last_resort: Option<FontHandle>,
    system_fallback: Option<SystemFallbackStyle>,
    /// Every font reachable without asking the system-fallback service, so an ASCII answer can be
    /// remembered as an index rather than as a pointer.
    fonts: Box<[FontHandle]>,
    /// OPTIMIZATION: An answer for a code point is the same answer until a load fills a face in, so
    ///               each is remembered with the fill generation it was found at; a racing write
    ///               stores the value the other thread computed.
    ascii_cache: [std::sync::atomic::AtomicU64; 128],
    /// The first font with a face and the ASCII code points it resolves.
    ascii_code_points_resolved_by_first_font: FirstFontAsciiCodePointsMemo,
    /// https://drafts.csswg.org/css-fonts-4/#invisible-fallback
    /// Built on demand, and only for a cascade that has a face in its block period.
    invisible_variants: std::sync::Mutex<std::collections::HashMap<FontId, FontHandle>>,
    /// The first available font, as an ASCII cache answer is remembered.
    first_available: std::sync::atomic::AtomicU64,
    /// The fill generation the ideographic advance was found at, above its bits, which are those of a NaN if no font has
    /// the glyph.
    ideographic_advance: std::sync::atomic::AtomicU64,
    /// Made on the first answer the ASCII cache does not take.
    beyond_ascii_answers: std::sync::OnceLock<Box<BeyondAsciiAnswers>>,
    /// How many times loads filled pending faces in, so a memo of what the cascade answered can
    /// tell an answer from before a fill.
    fill_generation: std::sync::atomic::AtomicU32,
    /// The number of the last fill applied to this cascade. See [`LAST_FONT_FILL`].
    last_fill: std::sync::atomic::AtomicU64,
}

/// The pending faces of a frozen cascade that loads filled in, each with the font it now selects:
/// what a cascade resolved against the newer @font-face table answers in their places. Made where
/// both cascades are live, and applied wherever the cascade's readers expect its change.
pub struct FrozenFontFills {
    list: Arc<FrozenFontList>,
    fills: Vec<(usize, FontHandle)>,
}

/// A cached answer naming the font a load filled into an entry, by the entry's index, rather than
/// one of [`FrozenFontList::fonts`].
const CACHED_FILLED_ENTRY: u32 = 1 << 31;

const _: () = {
    const fn assert_send_and_sync<T: Send + Sync>() {}
    assert_send_and_sync::<FrozenFontList>();
};

impl UnicodeRange {
    const EVERYTHING: Self = Self {
        first: 0,
        last: u32::MAX,
    };

    pub fn contains(self, code_point: u32) -> bool {
        code_point >= self.first && code_point <= self.last
    }
}

impl FrozenEntry {
    fn covers(&self, code_point: u32, ranges: &[UnicodeRange]) -> bool {
        if self.ranges.is_empty() {
            return true;
        }
        if !self.enclosing.contains(code_point) {
            return false;
        }
        ranges[self.ranges.clone()]
            .iter()
            .any(|range| range.contains(code_point))
    }

    /// The font the entry selects with: its own, or the one a load filled in.
    fn font(&self) -> Option<&FontHandle> {
        self.font.as_ref().or_else(|| self.loaded.get())
    }

    /// The font the entry selected with when `fill` was the last fill.
    fn font_as_of(&self, fill: u64) -> Option<&FontHandle> {
        self.font.as_ref().or_else(|| {
            let loaded = self.loaded.get()?;
            (self.loaded_by_fill.load(std::sync::atomic::Ordering::Relaxed) <= fill).then_some(loaded)
        })
    }

    /// The face's load state while it still waits on its load. A face whose display period is over contributes
    /// nothing and does not block the faces after it, so it does not wait.
    fn pending(&self) -> Option<(u64, PendingFontState)> {
        self.pending
            .filter(|(_, state)| *state != PendingFontState::Failed && self.loaded.get().is_none())
    }

    /// The font that the face has now, which a live lookup asks for.
    fn live_font(&self) -> Option<&FontHandle> {
        self.pending_font.as_ref()?.font()
    }

    /// Whether the entry waits on a load with no font to select yet, which a fill can change.
    fn awaits_fill(&self) -> bool {
        self.font.is_none() && self.pending().is_some()
    }

    fn selection<'a>(&'a self, ranges: &'a [UnicodeRange]) -> EntrySelection<'a> {
        EntrySelection {
            font: self.font(),
            is_generic: self.is_generic,
            pending: self.pending(),
            ranges: &ranges[self.ranges.clone()],
        }
    }
}

/// Whether two cascades' entries, as they select now, render every code point the same.
fn selections_resolve_alike<'a>(
    entries: impl ExactSizeIterator<Item = EntrySelection<'a>>,
    other_entries: impl ExactSizeIterator<Item = EntrySelection<'a>>,
) -> bool {
    let mut has_earlier_pending_selection = false;
    entries.len() == other_entries.len()
        && entries.zip(other_entries).all(|(entry, other_entry)| {
            if entry.font != other_entry.font
                || entry.ranges != other_entry.ranges
                || entry.is_generic != other_entry.is_generic
            {
                return false;
            }
            if entry.font.is_some() {
                // A preceding unresolved face can start fallback, which skips resident pending faces
                // but still considers loaded entries. Without one, both entries render the same font.
                return !has_earlier_pending_selection || entry.pending.is_some() == other_entry.pending.is_some();
            }
            has_earlier_pending_selection |= entry.pending.is_some();
            entry.pending == other_entry.pending
        })
}

impl FrozenFontFills {
    /// The fills that make `list` select as `resolved` does, where loads of faces `list` still
    /// waits on are all that tells them apart; none otherwise.
    pub fn toward(list: Arc<FrozenFontList>, resolved: &FrozenFontList) -> Option<Self> {
        if list.entries.len() != resolved.entries.len() {
            return None;
        }
        let fills: Vec<(usize, FontHandle)> = list
            .entries
            .iter()
            .zip(&resolved.entries)
            .enumerate()
            .filter_map(|(index, (entry, resolved_entry))| {
                let font = resolved_entry.font()?;
                (entry.awaits_fill() && resolved_entry.pending().is_none()).then(|| (index, font.clone()))
            })
            .collect();
        if fills.is_empty() {
            return None;
        }
        let filled = list.entries.iter().enumerate().map(|(index, entry)| {
            match fills.binary_search_by_key(&index, |(filled_index, _)| *filled_index) {
                Ok(fill) => EntrySelection {
                    font: Some(&fills[fill].1),
                    pending: None,
                    ..entry.selection(&list.ranges)
                },
                Err(_) => entry.selection(&list.ranges),
            }
        });
        let resolves_alike = list.last_resort == resolved.last_resort
            && list.system_fallback == resolved.system_fallback
            && selections_resolve_alike(
                filled,
                resolved.entries.iter().map(|entry| entry.selection(&resolved.ranges)),
            )
            && selections_resolve_alike(
                list.fallback_entries
                    .iter()
                    .map(|entry| entry.selection(&list.fallback_ranges)),
                resolved
                    .fallback_entries
                    .iter()
                    .map(|entry| entry.selection(&resolved.fallback_ranges)),
            )
            // The faces that the list waits on must make the fonts filled in, so what a live lookup answers agrees with
            // what the list answers once filled. A face sized by font-size-adjust, which the load moves, does not.
            && fills.iter().all(|(index, font)| list.entries[*index].live_font() == Some(font));
        resolves_alike.then_some(Self { list, fills })
    }

    /// Fills the faces in, and answers the number of the fill. A face some earlier fill already filled keeps the font
    /// it was given.
    pub fn apply(self) -> u64 {
        use std::sync::atomic::Ordering;
        let fill = LAST_FONT_FILL.fetch_add(1, Ordering::Relaxed) + 1;
        // NB: Both numbers are stored before the font, so whoever sees the font sees them too.
        self.list.last_fill.store(fill, Ordering::Relaxed);
        for (index, font) in self.fills {
            let entry = &self.list.entries[index];
            if entry.loaded.get().is_none() {
                entry.loaded_by_fill.store(fill, Ordering::Relaxed);
                let _ = entry.loaded.set(font);
            }
        }
        self.list
            .fill_generation
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        fill
    }
}

/// The number of the last fill applied to any cascade. What was laid out with the fonts of one fill can ask a cascade
/// for them later, while a load fills it in on another thread.
static LAST_FONT_FILL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The faces that render passes wanted while looking code points up in frozen cascades, each with whether it was
/// offered to the document once already, until the document requests their loads.
static WANTED_PENDING_FACES: Mutex<Vec<(u64, bool)>> = Mutex::new(Vec::new());

fn want_pending_face(face_id: u64, has_been_retried: bool) {
    WANTED_PENDING_FACES
        .lock()
        .expect("nothing panics with the list locked")
        .push((face_id, has_been_retried));
}

/// Requests the loads that render passes have wanted since the last call, and answers how many faces were still around
/// to request. Call this on the document thread once a pass has ended: `resolve` turns each number back into a face and
/// resolves it, which is what starts the fetch, arms the display-period timer and engages the load-event delayer.
pub fn request_wanted_pending_faces(resolve: impl Fn(u64) -> Option<PendingFontState>) -> usize {
    let wanted = std::mem::take(
        &mut *WANTED_PENDING_FACES
            .lock()
            .expect("nothing panics with the list locked"),
    );
    wanted
        .into_iter()
        .filter(|&(face_id, has_been_retried)| {
            let is_around = resolve(face_id).is_some();
            if !is_around && !has_been_retried {
                // A frozen cascade wants a face once and never again, so a want the document could not
                // act on is lost for good. Keep it for one more drain rather than drop it: the face may
                // only have been out of reach for this one. A want is offered exactly twice, so a face
                // that really is gone cannot make this spin.
                want_pending_face(face_id, true);
            }
            is_around
        })
        .count()
}

/// Makes a cascade of the fonts that a request selects, in the order that a lookup visits them.
#[derive(Default)]
pub struct FontCascadeListBuilder {
    entries: Vec<FrozenEntry>,
    ranges: Vec<UnicodeRange>,
    fallback_entries: Vec<FrozenEntry>,
    fallback_ranges: Vec<UnicodeRange>,
    last_resort: Option<FontHandle>,
    system_fallback: Option<SystemFallbackStyle>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FamilyKind {
    Named,
    Generic,
}

fn append_entries(
    entries: &mut Vec<FrozenEntry>,
    ranges: &mut Vec<UnicodeRange>,
    other_entries: impl Iterator<Item = FrozenEntry>,
    other_ranges: &[UnicodeRange],
) {
    let offset = ranges.len();
    ranges.extend_from_slice(other_ranges);
    entries.extend(other_entries.map(|entry| FrozenEntry {
        ranges: entry.ranges.start + offset..entry.ranges.end + offset,
        ..entry
    }));
}

impl FontCascadeListBuilder {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.last_resort.is_none()
    }

    /// The first font that is not a face waiting on its load.
    pub fn first_font(&self) -> Option<&FontHandle> {
        self.entries.iter().find_map(|entry| entry.font.as_ref())
    }

    /// Adds a font for its `unicode-range`, which is empty for one that covers every code point.
    pub fn add(&mut self, font: FontHandle, unicode_range: &[UnicodeRange]) {
        self.push(Some(font), unicode_range, None, None);
    }

    /// Adds a face that waits on its load. A lookup resolves it by its number only when it selects the face for a
    /// rendered code point. `state` is the period of its font-display timeline that a frozen lookup renders it in
    /// without resolving it, and `font` is what makes its font once it has loaded.
    pub fn add_pending_face(
        &mut self,
        unicode_range: &[UnicodeRange],
        face_id: u64,
        state: PendingFontState,
        font: Option<(FaceFontRequest, RenderingTypeface)>,
    ) {
        if !unicode_range.is_empty() {
            let font = font.map(|(request, typeface)| Box::new(PendingFaceFont::new(request, typeface)));
            self.push(None, unicode_range, Some((face_id, state)), font);
        }
    }

    fn push(
        &mut self,
        font: Option<FontHandle>,
        unicode_range: &[UnicodeRange],
        pending: Option<(u64, PendingFontState)>,
        pending_font: Option<Box<PendingFaceFont>>,
    ) {
        let offset = self.ranges.len();
        self.ranges.extend_from_slice(unicode_range);
        let enclosing = unicode_range
            .iter()
            .copied()
            .reduce(|enclosing, range| UnicodeRange {
                first: enclosing.first.min(range.first),
                last: enclosing.last.max(range.last),
            })
            .unwrap_or(UnicodeRange::EVERYTHING);
        self.entries.push(FrozenEntry {
            is_generic: false,
            font,
            ranges: offset..self.ranges.len(),
            enclosing,
            pending,
            pending_font,
            wanted: std::sync::atomic::AtomicBool::new(false),
            loaded: std::sync::OnceLock::new(),
            loaded_by_fill: std::sync::atomic::AtomicU64::new(0),
        });
    }

    /// Adds the fonts and the pending faces of a family after those before it.
    pub fn extend(&mut self, family: Self, kind: FamilyKind) {
        let entries = family.entries.into_iter().map(|entry| FrozenEntry {
            is_generic: entry.is_generic || (kind == FamilyKind::Generic && entry.pending.is_none()),
            ..entry
        });
        append_entries(&mut self.entries, &mut self.ranges, entries, &family.ranges);
    }

    /// Has a lookup ask the fonts of a family, but not its pending faces, for a code point that no font of the cascade
    /// has.
    pub fn extend_fallback(&mut self, family: Self) {
        let fonts = family.entries.into_iter().filter(|entry| entry.pending.is_none());
        append_entries(
            &mut self.fallback_entries,
            &mut self.fallback_ranges,
            fonts,
            &family.ranges,
        );
    }

    pub fn set_last_resort_font(&mut self, font: FontHandle) {
        self.last_resort = Some(font);
    }

    /// Has a lookup ask the installed fonts for a code point that no font of the cascade has.
    pub fn set_system_fallback(&mut self, style: SystemFallbackStyle) {
        self.system_fallback = Some(style);
    }

    pub fn build(self) -> Arc<FrozenFontList> {
        Arc::new(self.freeze())
    }

    fn freeze(mut self) -> FrozenFontList {
        for entry in &mut self.entries {
            // A face whose display period has failed never contributes a glyph and never blocks the faces after it. Only
            // a live lookup still asks the document for it.
            if let (Some((_, state)), Some(font)) = (entry.pending, &entry.pending_font)
                && state != PendingFontState::Failed
            {
                entry.font = font.font().cloned();
            }
        }
        let fonts = self
            .entries
            .iter()
            .chain(&self.fallback_entries)
            .filter_map(|entry| entry.font.as_ref())
            .chain(self.last_resort.as_ref())
            .cloned()
            .collect();
        FrozenFontList {
            entries: self.entries.into(),
            fallback_entries: self.fallback_entries.into(),
            ranges: self.ranges.into(),
            fallback_ranges: self.fallback_ranges.into(),
            last_resort: self.last_resort,
            system_fallback: self.system_fallback,
            fonts,
            ascii_cache: std::array::from_fn(|_| std::sync::atomic::AtomicU64::new(0)),
            ascii_code_points_resolved_by_first_font: FirstFontAsciiCodePointsMemo::default(),
            invisible_variants: std::sync::Mutex::new(std::collections::HashMap::new()),
            first_available: std::sync::atomic::AtomicU64::new(0),
            // NB: No list has loads fill it in this often.
            ideographic_advance: std::sync::atomic::AtomicU64::new(u64::MAX),
            beyond_ascii_answers: std::sync::OnceLock::new(),
            fill_generation: std::sync::atomic::AtomicU32::new(0),
            last_fill: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

// https://drafts.csswg.org/css-fonts-4/#cluster-matching
fn supported_cluster_prefix(
    text: &[u16],
    mut supports: impl FnMut(u32) -> bool,
    ignorable: impl Fn(u32) -> bool,
    mut compose: impl FnMut(usize) -> u32,
) -> usize {
    //    1. If all characters in the sequence b + c1 + c2 … are completely supported by the font, select this
    //       font for the sequence.
    let mut end = 0;
    while end < text.len() {
        let cp = code_point_at(text, end);
        if !(supports(cp) || (end > 0 && ignorable(cp))) {
            break;
        }
        end += code_unit_length_for_code_point(cp);
    }
    if end == text.len() {
        return end;
    }

    //    2. If a sequence of multiple codepoints is canonically equivalent to a single character and the font supports
    //       that character, select this font for the sequence and use the glyph associated with the canonically
    //       equivalent character for the entire cluster.
    // NB: A single character decomposes to at most four code points. HarfBuzz composes the original text during
    //     shaping, preserving its UTF-16 offsets.
    let mut length = 0;
    let mut longest = end;
    for i in 0..4 {
        if length == text.len() {
            break;
        }
        length += code_unit_length_for_code_point(code_point_at(text, length));
        if i > 0 && length > end {
            let cp = compose(length);
            if cp != 0 && supports(cp) {
                longest = length;
            }
        }
    }
    longest
}

impl FrozenFontList {
    pub fn empty() -> Self {
        FontCascadeListBuilder::default().freeze()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.last_resort.is_none()
    }

    /// The fonts of the entries that are not faces waiting on their loads, in cascade order.
    fn own_fonts(&self) -> impl Iterator<Item = &FontHandle> {
        self.entries
            .iter()
            .filter(|entry| entry.pending.is_none())
            .filter_map(|entry| entry.font.as_ref())
    }

    /// The first of [`Self::own_fonts`], or the last resort font.
    pub fn first(&self) -> &FontHandle {
        self.own_fonts()
            .next()
            .or(self.last_resort.as_ref())
            .expect("a published font cascade has a font")
    }

    /// Compares immutable selections, including pending faces and their font-display periods, rather than the
    /// mutable faces those selections were built from. Load-request identities and lookup caches do not affect
    /// which glyphs a snapshot renders.
    pub fn resolves_like(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
            || (self.last_resort == other.last_resort
                && self.system_fallback == other.system_fallback
                && selections_resolve_alike(
                    self.entries.iter().map(|entry| entry.selection(&self.ranges)),
                    other.entries.iter().map(|entry| entry.selection(&other.ranges)),
                )
                && selections_resolve_alike(
                    self.fallback_entries
                        .iter()
                        .map(|entry| entry.selection(&self.fallback_ranges)),
                    other
                        .fallback_entries
                        .iter()
                        .map(|entry| entry.selection(&other.fallback_ranges)),
                ))
    }

    /// How many times loads filled pending faces of the cascade in. What it answers for a code
    /// point, and its first available font, only move when this does.
    pub fn fill_generation(&self) -> u32 {
        self.fill_generation.load(std::sync::atomic::Ordering::Acquire)
    }

    fn invisible_variant(&self, font: &FontHandle) -> FontHandle {
        let mut variants = self
            .invisible_variants
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        variants
            .entry(font.id())
            .or_insert_with(|| font.invisible_variant())
            .clone()
    }

    fn system_fallback_font(&self, code_point: u32, presentation: EmojiPresentation, live: bool) -> Option<FontHandle> {
        let style = self.system_fallback.as_ref()?;
        let base_font = if live {
            self.live_first_available_font()
        } else {
            self.first_available_font()
        };
        let typeface = FontDatabase::of_process().fallback_typeface(
            code_point,
            &base_font.0,
            style.style,
            presentation.is_emoji,
        )?;
        Some(FontHandle(typeface.font(&FfiFontRequest {
            synthesis: typeface.synthesis_for(&style.synthesis, &style.variations),
            variations: Span::new(&style.variations),
            features: Span::new(&style.features),
            ..FfiFontRequest::at_size(style.point_size)
        })))
    }

    /// https://drafts.csswg.org/css-fonts-4/#font-matching-algorithm
    /// The font of a code point as a render pass sees the cascade, with every step that would ask
    /// the document replaced by what the document decided before the pass began.
    pub fn font_for_code_point(&self, code_point: u32, presentation: EmojiPresentation) -> FontHandle {
        self.font_for_code_point_borrowed(code_point, presentation).into_owned()
    }

    #[inline]
    pub fn font_for_code_point_borrowed(
        &self,
        code_point: u32,
        presentation: EmojiPresentation,
    ) -> Cow<'_, FontHandle> {
        self.font_for_code_point_in_language_borrowed(code_point, presentation, CaseLanguage::Default)
    }

    /// The font of a code point of text in the language, whose case mapping the small capitals of the text follow.
    #[inline]
    pub fn font_for_code_point_in_language_borrowed(
        &self,
        code_point: u32,
        presentation: EmojiPresentation,
        language: CaseLanguage,
    ) -> Cow<'_, FontHandle> {
        let remembered = if Self::ascii_cache_takes(code_point, presentation) {
            self.cached_font(&self.ascii_cache[code_point as usize])
        } else {
            self.remembered_beyond_ascii_font(code_point, presentation)
        };
        let font = match remembered {
            Some(font) => Cow::Borrowed(font),
            None => self.resolve_font_for_code_point(code_point, presentation, None),
        };
        Self::with_synthetic_small_caps(font, code_point, language)
    }

    /// The font that draws the code point with the font the cascade selected for it, which is the small caps variant
    /// of that font where the font hands the code point to it.
    #[inline]
    fn with_synthetic_small_caps(
        font: Cow<'_, FontHandle>,
        code_point: u32,
        language: CaseLanguage,
    ) -> Cow<'_, FontHandle> {
        if !font.synthesizes_small_caps() {
            return font;
        }
        match font {
            Cow::Borrowed(font) => Cow::Borrowed(
                font.synthetic_small_caps_variant_for(code_point, language)
                    .unwrap_or(font),
            ),
            Cow::Owned(font) => Cow::Owned(
                font.synthetic_small_caps_variant_for(code_point, language)
                    .cloned()
                    .unwrap_or(font),
            ),
        }
    }

    /// The font of a code point as the document sees the cascade now. A face that waits on its load is asked for its
    /// load, through `resolve`, and for the font that it has by now, where a lookup of a render pass only records that
    /// it wants the face. Call this on the thread of the document.
    pub fn live_font_for_code_point(
        &self,
        code_point: u32,
        presentation: EmojiPresentation,
        resolve: PendingFaceResolver<'_>,
    ) -> Cow<'_, FontHandle> {
        if self.entries.iter().all(|entry| entry.pending.is_none()) {
            return self.font_for_code_point_borrowed(code_point, presentation);
        }
        Self::with_synthetic_small_caps(
            self.resolve_font_for_code_point(code_point, presentation, Some(resolve)),
            code_point,
            CaseLanguage::Default,
        )
    }

    #[inline]
    fn ascii_cache_takes(code_point: u32, presentation: EmojiPresentation) -> bool {
        code_point < 128 && !presentation.is_emoji && !presentation.forced
    }

    #[inline]
    fn remembered_beyond_ascii_font(&self, code_point: u32, presentation: EmojiPresentation) -> Option<&FontHandle> {
        let answers = self.beyond_ascii_answers.get()?;
        let word = answers
            .word_for(code_point, presentation)
            .load(std::sync::atomic::Ordering::Relaxed);
        match RememberedFont::from_answer_word(word, self.fill_generation(), code_point, presentation)? {
            RememberedFont::OwnFont(index) => self.fonts.get(index),
            RememberedFont::FilledEntry(index) => self.entries.get(index)?.loaded.get(),
            RememberedFont::SystemFallbackFont(index) => answers.system_fallback_fonts.get(index)?.get(),
        }
    }

    fn remember_beyond_ascii(
        &self,
        code_point: u32,
        presentation: EmojiPresentation,
        generation: u32,
        font: &FontHandle,
    ) {
        let answers = self.beyond_ascii_answers.get_or_init(Box::default);
        let remembered = if let Some(index) = self.fonts.iter().position(|owned| owned == font) {
            RememberedFont::OwnFont(index)
        } else if let Some(index) = self.entries.iter().position(|entry| entry.loaded.get() == Some(font)) {
            RememberedFont::FilledEntry(index)
        } else if let Some(index) = answers.system_fallback_font_index(font) {
            RememberedFont::SystemFallbackFont(index)
        } else {
            return;
        };
        if let Some(word) = remembered.answer_word(generation, code_point, presentation) {
            answers
                .word_for(code_point, presentation)
                .store(word, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Whether font-variant-caps asks the fonts of the cascade for small capitals, which they can draw from text in
    /// another case, as the language of the text maps it.
    pub fn asks_for_small_capitals(&self) -> bool {
        let asks = |features: &[FfiShapeFeature]| {
            features
                .iter()
                .any(|feature| feature.requested_by_font_variant_caps && feature.value != 0)
        };
        self.system_fallback.as_ref().is_some_and(|style| asks(&style.features))
            || self
                .entries
                .iter()
                .chain(self.fallback_entries.iter())
                .filter_map(FrozenEntry::font)
                .chain(self.last_resort.as_ref())
                .any(|font| asks(font.shape_features()))
    }

    pub fn first_font_and_ascii_code_points_it_resolves_in_text_presentation(&self) -> Option<(&FontHandle, u128)> {
        let generation = self.fill_generation();
        // NB: Filling a face in moves which font resolves a code point, so an answer holds for its generation.
        let memo = &self.ascii_code_points_resolved_by_first_font;
        let (index, code_points) = memo.answer_at(generation).unwrap_or_else(|| {
            let answer = self.ascii_code_points_resolved_by_the_first_font();
            memo.remember(generation, answer);
            answer
        })?;
        self.entries[index].font().map(|font| (font, code_points))
    }

    fn ascii_code_points_resolved_by_the_first_font(&self) -> Option<(usize, u128)> {
        let index = self.entries.iter().position(|entry| entry.font().is_some())?;
        let entry = &self.entries[index];
        let font = entry.font()?;
        if font.is_emoji_font() {
            return None;
        }
        // NB: A letter that the font draws as a synthesized small capital resolves to the font's variant instead.
        let is_resolved_by_first_font = |code_point: u32| {
            !font.draws_as_synthetic_small_capital(code_point)
                && entry.covers(code_point, &self.ranges)
                && font.contains_glyph(code_point)
                && !self.entries[..index].iter().any(|earlier| {
                    earlier
                        .pending
                        .is_some_and(|(_, state)| state != PendingFontState::Failed)
                        && earlier.covers(code_point, &self.ranges)
                })
        };
        let code_points = (0..128)
            .filter(|&code_point| is_resolved_by_first_font(code_point))
            .fold(0u128, |code_points, code_point| code_points | 1 << code_point);
        Some((index, code_points))
    }

    fn author_font<'a>(
        &self,
        entry: &'a FrozenEntry,
        base: u32,
        live_resolver: Option<PendingFaceResolver<'_>>,
        display: &mut Option<PendingFontState>,
    ) -> Option<&'a FontHandle> {
        if !entry.covers(base, &self.ranges) {
            return None;
        }
        let pending = if live_resolver.is_some() {
            entry.pending
        } else {
            entry.pending()
        };
        let Some((face_id, state)) = pending else {
            return entry.font();
        };
        // https://drafts.csswg.org/css-fonts-4/#font-display-timeline
        // Doing this must not trigger loads of any of the fallback fonts.
        if display.is_some() {
            return None;
        }
        let (state, font) = if let Some(resolve) = live_resolver {
            match resolve(face_id)? {
                PendingFontState::Failed => return None,
                state => (state, entry.live_font()),
            }
        } else {
            (state, entry.font.as_ref())
        };
        if font.is_none() {
            if live_resolver.is_none() {
                self.note_wanted_pending_face(entry, face_id);
            }
            *display = Some(state);
        }
        font
    }

    // https://drafts.csswg.org/css-fonts-4/#cluster-matching
    pub fn font_for_cluster<'list>(
        &'list self,
        text: &[u16],
        presentation: EmojiPresentation,
        language: CaseLanguage,
        live_resolver: Option<PendingFaceResolver<'_>>,
    ) -> (Cow<'list, FontHandle>, usize) {
        let base = code_point_at(text, 0);
        let base_length = code_unit_length_for_code_point(base);
        let second = code_point_at(text, base_length);
        let needs_variant = matches!(second, 0x180b..=0x180d | 0x180f | 0xfe00..=0xfe0d | 0xe0100..=0xe01ef);
        let mut display = None;
        let mut longest = None;
        let mut longest_length = 0;
        let mut needs_emoji_font = false;
        let mut composed = [None; 8];
        let mut supported_prefix = |font: &FontHandle, entry: Option<(&FrozenEntry, &[UnicodeRange])>| {
            supported_cluster_prefix(
                text,
                |cp| entry.is_none_or(|(entry, ranges)| entry.covers(cp, ranges)) && font.contains_glyph(cp),
                |cp| crate::text_shaping::ladybird_gfx_code_point_is_default_ignorable(cp),
                |length| {
                    *composed[length - 1].get_or_insert_with(|| {
                        // SAFETY: LibUnicode reads only this prefix during the call.
                        unsafe { ladybird_gfx_single_nfc_character(text.as_ptr(), length) }
                    })
                },
            )
        };
        let matches_presentation = |font: &FontHandle| {
            if needs_variant {
                let mut glyph = 0;
                // SAFETY: The handle keeps the font alive and the output points to a local glyph ID.
                return unsafe {
                    crate::harfbuzz::hb_font_get_variation_glyph(font.harfbuzz_font(), base, second, &mut glyph)
                } != 0;
            }
            !presentation.forced || presentation.is_emoji == font.is_emoji_font()
        };
        let finish = |font: Cow<'list, FontHandle>, length, display| {
            let font = if display == Some(PendingFontState::Invisible) {
                Cow::Owned(self.invisible_variant(&font))
            } else {
                font
            };
            (Self::with_synthetic_small_caps(font, base, language), length)
        };

        // 1. For each family in the font list, a face is chosen using the style selection rules defined in the
        //    previous section.
        for entry in &self.entries {
            let Some(font) = self.author_font(entry, base, live_resolver, &mut display) else {
                continue;
            };
            let length = supported_prefix(font, Some((entry, &self.ranges)));
            if entry.is_generic && presentation.is_emoji && !presentation.forced && !font.is_emoji_font() {
                needs_emoji_font |= length > 0;
                continue;
            }
            if length == text.len() && matches_presentation(font) {
                return finish(Cow::Borrowed(font), length, display);
            }
            if length > longest_length {
                longest_length = length;
                longest = Some(font);
            }
        }

        // 2. If no font was found in the font list in step 1:
        //    1. If c1 is a variation selector, system fallback must be used to find a font that supports the full
        //       sequence of b + c1. If no font on the system supports the full sequence, match the single character b
        //       using the normal procedure for matching single characters and ignore the variation selector.
        //    2. Otherwise, the user agent may optionally use installed font fallback to match a font that supports
        //       the entire cluster.
        for entry in &self.fallback_entries {
            let Some(font) = entry.font() else { continue };
            if supported_prefix(font, Some((entry, &self.fallback_ranges))) != text.len() {
                continue;
            }
            if matches_presentation(font) && font.is_emoji_font() == presentation.is_emoji {
                return finish(Cow::Borrowed(font), text.len(), display);
            }
            if longest_length < text.len() {
                longest = Some(font);
                longest_length = text.len();
            }
        }
        // A digit alone can select a text font even in emoji presentation. Ask for the enclosing keycap instead.
        let key = if text.ends_with(&[0xfe0f, 0x20e3]) {
            0x20e3
        } else {
            base
        };
        let key = (longest.is_none() || presentation.forced || needs_variant).then_some(key);
        // The system font for a letter often lacks the mark that the font list lacks, so ask for that mark's font too.
        let missing = (longest_length < text.len()).then(|| code_point_at(text, longest_length));
        for key in key.into_iter().chain(missing) {
            if let Some(font) = self.system_fallback_font(key, presentation, live_resolver.is_some())
                && matches_presentation(&font)
                && (!needs_emoji_font || font.is_emoji_font())
                && supported_prefix(&font, None) == text.len()
            {
                return finish(Cow::Owned(font), text.len(), display);
            }
        }

        // 3. If no font is found in step 2, use the matching sequence from step 1 to determine the longest sequence
        //    that is completely supported by a font in the font list and attempt to match the remaining combining
        //    characters separately using the rules for single characters.
        if let Some(font) = longest {
            return finish(Cow::Borrowed(font), longest_length, display);
        }
        let font = self.resolve_font_for_code_point(base, presentation, live_resolver);
        let length = supported_prefix(&font, None).max(base_length);
        (Self::with_synthetic_small_caps(font, base, language), length)
    }

    #[inline(never)]
    fn resolve_font_for_code_point(
        &self,
        code_point: u32,
        presentation: EmojiPresentation,
        live_resolver: Option<PendingFaceResolver<'_>>,
    ) -> Cow<'_, FontHandle> {
        let live = live_resolver.is_some();
        let generation = self.fill_generation();
        let presentation_matches = |font: &FontHandle| font.is_emoji_font() == presentation.is_emoji;
        let contains_glyph = |entry: &FrozenEntry, ranges: &[UnicodeRange]| -> bool {
            let Some(font) = entry.font() else { return false };
            if entry.ranges.is_empty() {
                return font.contains_glyph(code_point);
            }
            entry.covers(code_point, ranges) && font.contains_glyph(code_point)
        };

        let mut display = None;
        let mut author_glyph_match: Option<&FontHandle> = None;
        let mut selected: Option<&FontHandle> = None;

        for entry in &self.entries {
            let Some(font) = self.author_font(entry, code_point, live_resolver, &mut display) else {
                continue;
            };
            if !font.contains_glyph(code_point) {
                continue;
            }
            let prefer_emoji = entry.is_generic && presentation.is_emoji;
            if !(presentation.forced || prefer_emoji) || presentation_matches(font) {
                selected = Some(font);
                break;
            }
            author_glyph_match = author_glyph_match.or(Some(font));
        }
        let invisible = display == Some(PendingFontState::Invisible);

        let mut fallback_glyph_match: Option<&FontHandle> = None;
        if selected.is_none() {
            for entry in &self.fallback_entries {
                if !contains_glyph(entry, &self.fallback_ranges) {
                    continue;
                }
                let font = entry.font().expect("an entry with a glyph has a font");
                if presentation_matches(font) {
                    selected = Some(font);
                    break;
                }
                fallback_glyph_match = fallback_glyph_match.or(Some(font));
            }
        }

        // NB: What a live lookup answers can change with the next answer of the document, so it is not remembered.
        let finish = |font| self.finish(code_point, presentation, generation, invisible, font, !live);
        if let Some(font) = selected {
            return finish(Cow::Borrowed(font));
        }

        if let Some(fallback) = self.system_fallback_font(code_point, presentation, live)
            && (presentation_matches(&fallback) || (author_glyph_match.is_none() && fallback_glyph_match.is_none()))
        {
            return finish(Cow::Owned(fallback));
        }

        let font = author_glyph_match
            .or(fallback_glyph_match)
            .or(self.last_resort.as_ref());
        match font {
            Some(font) => finish(Cow::Borrowed(font)),
            // A cascade with no fonts at all cannot answer; only a list nobody published can be
            // in that state, and the layout stage never receives one.
            None => panic!("frozen font cascade has no font for U+{code_point:04X}"),
        }
    }

    /// https://drafts.csswg.org/css-fonts/#first-available-font
    /// The first font whose `unicode-range` does not exclude U+0020 SPACE, skipping faces still
    /// waiting on their loads, or the last resort font, as a render pass sees the cascade.
    pub fn first_available_font(&self) -> &FontHandle {
        if let Some(font) = self.cached_font(&self.first_available) {
            return font;
        }
        const SPACE: u32 = 0x20;
        let generation = self.fill_generation();
        let font = self
            .entries
            .iter()
            .filter(|entry| entry.covers(SPACE, &self.ranges))
            .find_map(FrozenEntry::font)
            .or(self.last_resort.as_ref())
            .expect("a published font cascade has a first available font");
        self.remember(&self.first_available, generation, font);
        font
    }

    /// The first available font when `fill` was the last fill.
    pub fn first_available_font_as_of(&self, fill: u64) -> &FontHandle {
        // NB: A font that a later fill gave is only seen together with the number of that fill, so the number is read
        //     after the font.
        let font = self.first_available_font();
        if self.last_fill.load(std::sync::atomic::Ordering::Relaxed) <= fill {
            return font;
        }
        const SPACE: u32 = 0x20;
        self.entries
            .iter()
            .filter(|entry| entry.covers(SPACE, &self.ranges))
            .find_map(|entry| entry.font_as_of(fill))
            .or(self.last_resort.as_ref())
            .expect("a published font cascade has a first available font")
    }

    /// https://drafts.csswg.org/css-values-4/#ic
    /// The advance of the CJK water ideograph (U+6C34) in the first font of the cascade that has a glyph for it,
    /// skipping faces still waiting on their loads, as a render pass sees the cascade. None if no font has one.
    pub fn ideographic_advance(&self) -> Option<f32> {
        // OPTIMIZATION: The font metrics of every style name the advance, though few lengths read it.
        use std::sync::atomic::Ordering::Relaxed;
        let generation = self.fill_generation();
        let remembered = self.ideographic_advance.load(Relaxed);
        let advance = if (remembered >> 32) as u32 == generation {
            f32::from_bits(remembered as u32)
        } else {
            let advance = self.ideographic_advance_of(|entry| entry.font()).unwrap_or(f32::NAN);
            self.ideographic_advance
                .store((u64::from(generation) << 32) | u64::from(advance.to_bits()), Relaxed);
            advance
        };
        (!advance.is_nan()).then_some(advance)
    }

    /// [`Self::ideographic_advance`] as the document sees the cascade now, where a face that waits on its load counts
    /// with the font that it has by now. A metric probe must not load a face, so the document is not asked for any.
    pub fn live_ideographic_advance(&self) -> Option<f32> {
        self.ideographic_advance_of(|entry| entry.font().or_else(|| entry.live_font()))
    }

    fn ideographic_advance_of<'a>(
        &'a self,
        font_of: impl Fn(&'a FrozenEntry) -> Option<&'a FontHandle>,
    ) -> Option<f32> {
        const CJK_WATER: u32 = 0x6C34;
        self.entries
            .iter()
            .filter(|entry| entry.covers(CJK_WATER, &self.ranges))
            .filter_map(font_of)
            .chain(self.last_resort.as_ref())
            .find_map(|font| font.horizontal_advance_of_code_point(CJK_WATER))
    }

    /// The first available font as the document sees the cascade now, where a face that waits on
    /// its load counts with the font that it has by now. A metric probe must not load a face, so
    /// the document is not asked for any.
    pub fn live_first_available_font(&self) -> &FontHandle {
        const SPACE: u32 = 0x20;
        self.entries
            .iter()
            .filter(|entry| entry.covers(SPACE, &self.ranges))
            .find_map(|entry| entry.font().or_else(|| entry.live_font()))
            .or(self.last_resort.as_ref())
            .expect("a published font cascade has a first available font")
    }

    /// The font a cache word remembers, if it remembers one found since the last fill.
    fn cached_font(&self, cache: &std::sync::atomic::AtomicU64) -> Option<&FontHandle> {
        let word = cache.load(std::sync::atomic::Ordering::Relaxed);
        if (word >> 32) as u32 != self.fill_generation() {
            return None;
        }
        match word as u32 {
            0 => None,
            token if token & CACHED_FILLED_ENTRY != 0 => {
                self.entries[(token & !CACHED_FILLED_ENTRY) as usize].loaded.get()
            }
            token => Some(&self.fonts[token as usize - 1]),
        }
    }

    /// Remembers `font`, found at the fill generation `generation`, in a cache word, where it is one
    /// of the cascade's own fonts or a font a load filled in.
    fn remember(&self, cache: &std::sync::atomic::AtomicU64, generation: u32, font: &FontHandle) {
        if let Some(token) = self.cache_token(font) {
            cache.store(
                (u64::from(generation) << 32) | u64::from(token),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
    }

    /// How a cache word remembers one of the cascade's own fonts, or a font a load filled in.
    fn cache_token(&self, font: &FontHandle) -> Option<u32> {
        if let Some(index) = self.fonts.iter().position(|owned| owned == font) {
            return Some(index as u32 + 1);
        }
        self.entries
            .iter()
            .position(|entry| entry.loaded.get() == Some(font))
            .map(|index| index as u32 | CACHED_FILLED_ENTRY)
    }

    /// https://drafts.csswg.org/css-values-4/#font-relative-lengths
    /// Wants the loads of the faces still loading ahead of the first available font, as a length
    /// relative to a metric of that font (ex, cap, ch, ic, lh) reads the first of them that covers
    /// U+0020 once it loads. The document requests them once the pass ends, as it does those a
    /// render pass wants.
    pub fn want_first_available_font_loads(&self) {
        const SPACE: u32 = 0x20;
        for entry in self.entries.iter().filter(|entry| entry.covers(SPACE, &self.ranges)) {
            if entry.font().is_some() {
                return;
            }
            if let Some((face_id, _)) = entry.pending() {
                self.note_wanted_pending_face(entry, face_id);
            }
        }
    }

    fn note_wanted_pending_face(&self, entry: &FrozenEntry, face_id: u64) {
        if entry.wanted.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        want_pending_face(face_id, false);
    }

    /// Remembers the answer `font`, which is one of the cascade's own fonts, borrowed, or one the system fallback
    /// service answered with, owned.
    fn finish<'list>(
        &'list self,
        code_point: u32,
        presentation: EmojiPresentation,
        generation: u32,
        invisible: bool,
        font: Cow<'list, FontHandle>,
        remember: bool,
    ) -> Cow<'list, FontHandle> {
        if invisible {
            // An invisible answer is never cached: it is the rare path, and caching it would make
            // the memo depend on which pending face the walk happened to reach first.
            return Cow::Owned(self.invisible_variant(&font));
        }
        let font = match font {
            Cow::Borrowed(own_font) => own_font,
            Cow::Owned(system_fallback_font) => {
                match self
                    .beyond_ascii_answers
                    .get_or_init(Box::default)
                    .keep_system_fallback_font(system_fallback_font)
                {
                    Ok(kept) => kept,
                    Err(not_kept) => return Cow::Owned(not_kept),
                }
            }
        };
        if !remember {
            return Cow::Borrowed(font);
        }
        if Self::ascii_cache_takes(code_point, presentation) {
            self.remember(&self.ascii_cache[code_point as usize], generation, font);
        } else {
            self.remember_beyond_ascii(code_point, presentation, generation, font);
        }
        Cow::Borrowed(font)
    }
}

impl std::fmt::Debug for FrozenFontList {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FrozenFontList")
            .field("entries", &self.entries.len())
            .field("fallback_entries", &self.fallback_entries.len())
            .finish()
    }
}

/// An `Arc<FrozenFontList>` the computed font payload owns, erased so the C++ mirror of that
/// payload sees one opaque pointer, which is a `Gfx::FontCascadeList` to C++. Rust names the list
/// through [`FrozenFontListRef::list`].
#[repr(C)]
pub struct FrozenFontListRef {
    pointer: *const c_void,
}

// SAFETY: The reference is an `Arc<FrozenFontList>`, and a frozen list is Send and Sync.
unsafe impl Send for FrozenFontListRef {}
// SAFETY: See the Send implementation above.
unsafe impl Sync for FrozenFontListRef {}

impl FrozenFontListRef {
    pub const fn null() -> Self {
        Self {
            pointer: std::ptr::null(),
        }
    }

    /// A reference of its own to a list that C++ lends, or a null reference for a null pointer.
    ///
    /// # Safety
    ///
    /// `list` must be null or a live list that a [`FontCascadeListBuilder`] built.
    pub unsafe fn retain(list: *const c_void) -> Self {
        if !list.is_null() {
            // SAFETY: Guaranteed by the caller.
            unsafe { Arc::increment_strong_count(list.cast::<FrozenFontList>()) };
        }
        Self { pointer: list }
    }

    /// # Safety
    ///
    /// `list` must be null or a live list that a [`FontCascadeListBuilder`] built, with a
    /// reference that the caller gives up to this.
    pub const unsafe fn adopt(list: *const c_void) -> Self {
        Self { pointer: list }
    }

    pub fn new(list: Arc<FrozenFontList>) -> Self {
        Self {
            pointer: Arc::into_raw(list).cast(),
        }
    }

    #[inline]
    pub fn is_null(&self) -> bool {
        self.pointer.is_null()
    }

    #[inline]
    pub fn as_raw(&self) -> *const c_void {
        self.pointer
    }

    /// The list this reference owns, or `None` for a payload that never received one.
    #[inline]
    pub fn list(&self) -> Option<&FrozenFontList> {
        // SAFETY: A non-null pointer is one `Arc::into_raw` produced and this reference still owns.
        (!self.pointer.is_null()).then(|| unsafe { &*self.pointer.cast::<FrozenFontList>() })
    }

    /// A counted reference to the list, for a render row that must outlive the payload it came from.
    pub fn to_arc(&self) -> Option<Arc<FrozenFontList>> {
        if self.pointer.is_null() {
            return None;
        }
        // SAFETY: The pointer is one `Arc::into_raw` produced; the clone is balanced by the
        // `ManuallyDrop`, so this reference keeps its own count.
        unsafe {
            let borrowed = std::mem::ManuallyDrop::new(Arc::from_raw(self.pointer.cast::<FrozenFontList>()));
            Some(Arc::clone(&borrowed))
        }
    }
}

impl Clone for FrozenFontListRef {
    fn clone(&self) -> Self {
        match self.to_arc() {
            Some(list) => Self::new(list),
            None => Self::null(),
        }
    }
}

impl Drop for FrozenFontListRef {
    fn drop(&mut self) {
        if self.pointer.is_null() {
            return;
        }
        // SAFETY: Construction took the reference this releases.
        unsafe { drop(Arc::from_raw(self.pointer.cast::<FrozenFontList>())) };
    }
}

impl PartialEq for FrozenFontListRef {
    fn eq(&self, other: &Self) -> bool {
        self.pointer == other.pointer
    }
}

impl Eq for FrozenFontListRef {}

impl std::fmt::Debug for FrozenFontListRef {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("FrozenFontListRef").field(&self.pointer).finish()
    }
}

/// # Safety
///
/// `frozen` must be a live `Gfx::FontCascadeList`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_gfx_frozen_font_list_retain(frozen: *const c_void) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Arc::increment_strong_count(frozen.cast::<FrozenFontList>()) };
}

/// # Safety
///
/// `frozen` must be a live `Gfx::FontCascadeList`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_gfx_frozen_font_list_release(frozen: *const c_void) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Arc::decrement_strong_count(frozen.cast::<FrozenFontList>()) };
}

/// # Safety
///
/// `frozen` must be a live `Gfx::FontCascadeList`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_gfx_frozen_font_list_first_available_font(frozen: *const c_void) -> *const c_void {
    // SAFETY: Guaranteed by the caller.
    unsafe { &*frozen.cast::<FrozenFontList>() }
        .live_first_available_font()
        .as_raw()
}

/// The `index`th font of a cascade that is not a face waiting on its load, or null past the last.
///
/// # Safety
///
/// `frozen` must be a live `Gfx::FontCascadeList`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_gfx_frozen_font_list_font(frozen: *const c_void, index: usize) -> *const c_void {
    // SAFETY: Guaranteed by the caller.
    unsafe { &*frozen.cast::<FrozenFontList>() }
        .own_fonts()
        .nth(index)
        .map_or(std::ptr::null(), FontHandle::as_raw)
}

#[cfg(test)]
mod cascade_tests;

#[cfg(test)]
mod emphasis_mark_request_tests {
    use super::{FfiFontMetricsOverrides, FfiFontRequest};
    use ak::Span;

    #[test]
    fn a_font_whose_marks_are_as_large_as_its_text_is_not_asked_for_again() {
        let point_size_of_marks = |point_size| {
            let request = FfiFontRequest {
                point_size,
                is_invisible: false,
                palette_index: 0,
                synthesis: Default::default(),
                metrics_overrides: FfiFontMetricsOverrides {
                    ascent: f32::NAN,
                    descent: f32::NAN,
                    line_gap: f32::NAN,
                },
                variations: Span::default(),
                features: Span::default(),
                palette_overrides: Span::default(),
            };
            let marks = request.for_emphasis_marks()?;
            assert!(!marks.is_same_cached_font(&request));
            Some(marks.point_size)
        };
        assert_eq!(point_size_of_marks(12.0), Some(6.0));
        assert_eq!(point_size_of_marks(f32::from_bits(1)), Some(0.0));
        for point_size in [0.0, -0.0, f32::INFINITY, f32::NAN] {
            assert_eq!(point_size_of_marks(point_size), None);
        }
    }
}

#[cfg(test)]
mod first_font_ascii_code_points_memo_tests {
    use super::FirstFontAsciiCodePointsMemo;

    #[test]
    fn an_answer_holds_for_its_fill_generation() {
        let memo = FirstFontAsciiCodePointsMemo::default();
        assert_eq!(memo.answer_at(0), None);

        let code_points = (7_u128 << 64) | 9;
        memo.remember(3, Some((5, code_points)));
        assert_eq!(memo.answer_at(3), Some(Some((5, code_points))));
        assert_eq!(memo.answer_at(4), None);

        memo.remember(4, None);
        assert_eq!(memo.answer_at(4), Some(None));
        assert_eq!(memo.answer_at(3), None);
    }
}

#[cfg(test)]
mod beyond_ascii_answer_word_tests {
    use super::{EmojiPresentation, RememberedFont};

    const TEXT: EmojiPresentation = EmojiPresentation {
        is_emoji: false,
        forced: false,
    };
    const FORCED_EMOJI: EmojiPresentation = EmojiPresentation {
        is_emoji: true,
        forced: true,
    };

    #[test]
    fn an_answer_holds_for_its_code_point_presentation_and_fill_generation() {
        for font in [
            RememberedFont::OwnFont(0),
            RememberedFont::FilledEntry(5),
            RememberedFont::SystemFallbackFont(127),
        ] {
            let word = font.answer_word(3, 0x4e2d, TEXT).unwrap();
            assert_eq!(RememberedFont::from_answer_word(word, 3, 0x4e2d, TEXT), Some(font));
            assert_eq!(RememberedFont::from_answer_word(word, 4, 0x4e2d, TEXT), None);
            assert_eq!(RememberedFont::from_answer_word(word, 3, 0x4e2d + 512, TEXT), None);
            assert_eq!(RememberedFont::from_answer_word(word, 3, 0x4e2d, FORCED_EMOJI), None);
        }

        let word = RememberedFont::OwnFont(1)
            .answer_word(0, 0x10ffff, FORCED_EMOJI)
            .unwrap();
        assert_eq!(
            RememberedFont::from_answer_word(word, 0, 0x10ffff, FORCED_EMOJI),
            Some(RememberedFont::OwnFont(1))
        );
    }

    #[test]
    fn an_empty_word_or_a_font_index_that_does_not_fit_remembers_nothing() {
        assert_eq!(RememberedFont::from_answer_word(0, 0, 0, TEXT), None);
        assert_eq!(RememberedFont::OwnFont(128).answer_word(0, 0x4e2d, TEXT), None);
    }
}
