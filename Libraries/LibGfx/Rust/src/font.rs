/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::face::FfiFaceStyle;
use crate::font_capitals::{self, SmallCapsSynthesis, SmallCapsVariant};
use crate::font_database::FontDatabase;
use crate::font_metrics::{self, FfiFontPixelMetrics};
use crate::harfbuzz::{HarfBuzzFont, HbFont};
use crate::math_table::MathData;
use crate::typeface::{FfiFontSynthesisRequest, RasterizerData, Typeface};
use ak::{FastHasher, Span};
use std::borrow::Cow;
use std::ffi::c_void;
use std::hash::Hasher;
use std::ptr::NonNull;
use std::sync::Arc;

unsafe extern "C" {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmojiPresentation {
    pub is_emoji: bool,
    pub forced: bool,
}

/// Whether `code_point` only ever extends the emoji sequence it follows: a zero width joiner, a variation selector, an
/// emoji modifier, a tag character, or the combining enclosing keycap. The font that draws what it follows draws it
/// too, where that font has a glyph for it.
/// https://www.unicode.org/reports/tr51/#Emoji_Sequences
pub fn code_point_extends_emoji_sequence(code_point: u32) -> bool {
    matches!(
        code_point,
        0x200d | 0xfe0e | 0xfe0f | 0x20e3 | 0x1f3fb..=0x1f3ff | 0xe0020..=0xe007f
    )
}

/// Whether a zero width joiner right after `code_point` joins what follows it to an emoji sequence: `code_point` is an
/// emoji by default, or it ends the emoji sequence it's in. A joiner after any other character, as in Indic or Arabic
/// text, joins no emoji.
/// https://www.unicode.org/reports/tr51/#def_emoji_zwj_element
pub fn code_point_ends_emoji_zwj_element(code_point: u32) -> bool {
    matches!(code_point, 0xfe0f | 0x20e3 | 0x1f3fb..=0x1f3ff | 0xe007f)
        || emoji_presentation_for_code_point(code_point, None, None).is_emoji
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
    /// Asks the document for the load of a face, and gives its `Gfx::PendingFontState`, or `PENDING_FACE_IS_GONE`.
    fn ladybird_gfx_pending_face_resolve(face_id: u64) -> u8;
    /// The font that a face has by now, with a reference that the caller takes over, or null.
    fn ladybird_gfx_pending_face_font(font: *mut c_void) -> *const c_void;
    fn ladybird_gfx_pending_face_font_release(font: *mut c_void);

    // The process-wide state this crate is not allowed to hold; see `LibGfx/RustProcessState.cpp`.
    safe fn ladybird_gfx_process_next_font_id() -> u64;
    fn ladybird_gfx_process_note_wanted_pending_face(face_id: u64);
    fn ladybird_gfx_process_requeue_wanted_pending_face(face_id: u64);
    fn ladybird_gfx_process_take_wanted_pending_faces(
        context: *mut c_void,
        visit: extern "C" fn(*mut c_void, u64, bool),
    );
}

/// A `Gfx::FontCascadeList` as flat arrays, in the order that a lookup visits its entries. C++ lends the arrays and the
/// fonts for one call.
#[repr(C)]
pub struct FfiCascadeSnapshot {
    pub entries: *const FfiCascadeSnapshotEntry,
    pub entry_count: usize,
    /// The `unicode-range` of every entry, one after the other.
    pub ranges: *const FfiCascadeSnapshotRange,
    pub range_count: usize,
    pub fallback_entries: *const FfiCascadeSnapshotEntry,
    pub fallback_entry_count: usize,
    pub fallback_ranges: *const FfiCascadeSnapshotRange,
    pub fallback_range_count: usize,
    pub last_resort_font: *const c_void,
    pub system_fallback_features: *const FfiShapeFeature,
    pub system_fallback_feature_count: usize,
    pub system_fallback_point_size: f32,
    pub system_fallback_weight: u16,
    pub system_fallback_width: u16,
    pub system_fallback_slope: u8,
    pub system_fallback_variations: *const FfiVariationAxis,
    pub system_fallback_variation_count: usize,
    pub system_fallback_synthesis: FfiFallbackSynthesis,
    pub has_system_fallback: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FfiVariationAxis {
    pub tag: [u8; 4],
    pub value: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FfiFallbackSynthesis {
    pub oblique_angle: f32,
    pub allows_weight: bool,
    pub allows_style: bool,
    pub allows_small_caps: bool,
}

/// A `Gfx::ShapeFeature`: an OpenType feature tag, its value, whether font-feature-settings set it, and whether
/// font-variant-caps asks for it.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct FfiShapeFeature {
    pub(crate) tag: [u8; 4],
    pub(crate) value: u32,
    pub(crate) set_by_feature_settings: bool,
    pub(crate) requested_by_font_variant_caps: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiCascadeSnapshotEntry {
    /// The font of the entry, or null for a face that still waits on its load without one.
    pub font: *const c_void,
    /// Where the `unicode-range` of the entry starts in the ranges of the snapshot.
    pub range_offset: usize,
    pub range_count: usize,
    /// Zero unless the entry is a face that waits on its load: the number the document knows the face by.
    pub face_id: u64,
    pub pending_state: u8,
    pub is_generic: bool,
    /// What makes the font of such a face once it has loaded, or null. The list takes it over.
    pub pending_font: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiCascadeSnapshotRange {
    pub first_code_point: u32,
    pub last_code_point: u32,
}

/// Mirrors `Gfx::PendingFontState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingFontState {
    Invisible,
    Visible,
    /// The display period of the face is over. Only a live lookup still asks for such a face.
    Failed,
}

const PENDING_FACE_IS_GONE: u8 = 3;

impl PendingFontState {
    fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Invisible),
            1 => Some(Self::Visible),
            2 => Some(Self::Failed),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UnicodeRange {
    first: u32,
    last: u32,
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
    pending_font: Option<PendingFaceFont>,
    /// Set once a render pass has wanted this face, so the document requests its load only once
    /// per frozen cascade.
    wanted: std::sync::atomic::AtomicBool,
    /// The font a pending face's load filled in, after which the entry selects exactly as a loaded
    /// face's would. A cascade keeps its identity across the load, so the styles naming it stay
    /// the same and only what reads its fonts runs again.
    loaded: std::sync::OnceLock<FontHandle>,
}

/// What C++ makes the font of a face that waits on its load with, once the face has loaded, and
/// the font that it made. The list owns it.
struct PendingFaceFont {
    make: NonNull<c_void>,
    /// Held while `make` runs. `make` is an `AK::Function`, whose count of the calls running in
    /// it is not atomic, so two threads must not call it at once.
    making: std::sync::Mutex<()>,
    font: std::sync::OnceLock<FontHandle>,
}

// SAFETY: Making a font reads the typeface that the face publishes under a lock, and makes the
// font through `Gfx::Typeface::font()`, which takes a lock too. Only one thread at a time calls
// `make`, see `making`. What `make` holds is counted atomically, so it may be released on any
// thread.
unsafe impl Send for PendingFaceFont {}
// SAFETY: See the Send implementation above.
unsafe impl Sync for PendingFaceFont {}

impl Drop for PendingFaceFont {
    fn drop(&mut self) {
        // SAFETY: The list took `make` over, and nothing uses it after this.
        unsafe { ladybird_gfx_pending_face_font_release(self.make.as_ptr()) };
    }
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

/// How this cascade asks for a font no listed family covers.
#[derive(Clone, Debug, PartialEq)]
struct SystemFallbackStyle {
    point_size: f32,
    weight: u16,
    width: u16,
    slope: u8,
    /// The features the cascade's request asks of every font, which the system fallback font applies as well.
    features: Box<[FfiShapeFeature]>,
    variations: Box<[FfiVariationAxis]>,
    synthesis: FfiFallbackSynthesis,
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
/// behind in [`take_wanted_pending_faces`].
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
    /// Made on the first answer the ASCII cache does not take.
    beyond_ascii_answers: std::sync::OnceLock<Box<BeyondAsciiAnswers>>,
    /// How many times loads filled pending faces in, so a memo of what the cascade answered can
    /// tell an answer from before a fill.
    fill_generation: std::sync::atomic::AtomicU32,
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

    fn contains(self, code_point: u32) -> bool {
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

    /// The face's load state while it still waits on its load. A face whose display period is over contributes
    /// nothing and does not block the faces after it, so it does not wait.
    fn pending(&self) -> Option<(u64, PendingFontState)> {
        self.pending
            .filter(|(_, state)| *state != PendingFontState::Failed && self.loaded.get().is_none())
    }

    /// The font that the face has now, which a live lookup asks for.
    fn live_font(&self) -> Option<&FontHandle> {
        let pending_font = self.pending_font.as_ref()?;
        if let Some(font) = pending_font.font.get() {
            return Some(font);
        }
        let _making = pending_font
            .making
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // NB: Another thread may have made the font while this one waited.
        if let Some(font) = pending_font.font.get() {
            return Some(font);
        }
        // SAFETY: The list owns `make`, which answers with a live font and a reference for the caller, or with null.
        let font = unsafe { ladybird_gfx_pending_face_font(pending_font.make.as_ptr()) };
        if font.is_null() {
            return None;
        }
        // SAFETY: As above.
        let font = unsafe { FontHandle::adopt(font) };
        Some(pending_font.font.get_or_init(|| font))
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

    /// Fills the faces in. A face some earlier fill already filled keeps the font it was given.
    pub fn apply(self) {
        for (index, font) in self.fills {
            let _ = self.list.entries[index].loaded.set(font);
        }
        self.list
            .fill_generation
            .fetch_add(1, std::sync::atomic::Ordering::Release);
    }
}

/// Drains the faces render passes have wanted since the last call. The document turns each number
/// back into a face and resolves it, which is what starts the fetch and the display-period timer.
///
/// The list itself is LibGfx's C++ side's rather than a `static` here: this crate is compiled into
/// more than one library, and on a linker with two-level namespaces a list one copy pushed to would
/// not be the list the other copy drains. See `LibGfx/RustProcessState.cpp`.
pub fn take_wanted_pending_faces() -> Vec<(u64, bool)> {
    extern "C" fn visit(context: *mut c_void, face_id: u64, has_been_retried: bool) {
        // SAFETY: The context is the vector below, alive for the call.
        unsafe { &mut *context.cast::<Vec<(u64, bool)>>() }.push((face_id, has_been_retried));
    }
    let mut wanted = Vec::new();
    // SAFETY: The context outlives the call, and the callback only appends to it.
    unsafe { ladybird_gfx_process_take_wanted_pending_faces((&raw mut wanted).cast(), visit) };
    wanted
}

impl FrozenFontList {
    pub fn empty() -> Self {
        Self {
            entries: Box::new([]),
            fallback_entries: Box::new([]),
            ranges: Box::new([]),
            fallback_ranges: Box::new([]),
            last_resort: None,
            system_fallback: None,
            fonts: Box::new([]),
            ascii_cache: std::array::from_fn(|_| std::sync::atomic::AtomicU64::new(0)),
            ascii_code_points_resolved_by_first_font: FirstFontAsciiCodePointsMemo::default(),
            invisible_variants: std::sync::Mutex::new(std::collections::HashMap::new()),
            first_available: std::sync::atomic::AtomicU64::new(0),
            beyond_ascii_answers: std::sync::OnceLock::new(),
            fill_generation: std::sync::atomic::AtomicU32::new(0),
        }
    }

    /// # Safety
    ///
    /// The arrays and the fonts that the snapshot names must be live.
    unsafe fn from_snapshot(snapshot: &FfiCascadeSnapshot) -> Self {
        // SAFETY: The caller guarantees that the arrays are live.
        let (ffi_entries, ffi_ranges, ffi_fallback_entries, ffi_fallback_ranges, system_fallback_features, variations) = unsafe {
            (
                ak::slice_from_raw_parts(snapshot.entries, snapshot.entry_count),
                ak::slice_from_raw_parts(snapshot.ranges, snapshot.range_count),
                ak::slice_from_raw_parts(snapshot.fallback_entries, snapshot.fallback_entry_count),
                ak::slice_from_raw_parts(snapshot.fallback_ranges, snapshot.fallback_range_count),
                ak::slice_from_raw_parts(
                    snapshot.system_fallback_features,
                    snapshot.system_fallback_feature_count,
                ),
                ak::slice_from_raw_parts(
                    snapshot.system_fallback_variations,
                    snapshot.system_fallback_variation_count,
                ),
            )
        };
        let last_resort = (!snapshot.last_resort_font.is_null()).then(|| {
            // SAFETY: The caller guarantees that the fonts are live.
            unsafe { FontHandle::retain(snapshot.last_resort_font) }
        });

        let convert_ranges = |ffi: &[FfiCascadeSnapshotRange]| -> Box<[UnicodeRange]> {
            ffi.iter()
                .map(|range| UnicodeRange {
                    first: range.first_code_point,
                    last: range.last_code_point,
                })
                .collect()
        };
        let ranges = convert_ranges(ffi_ranges);
        let fallback_ranges = convert_ranges(ffi_fallback_ranges);

        let mut fonts = Vec::new();
        let mut convert_entries = |ffi: &[FfiCascadeSnapshotEntry], ranges: &[UnicodeRange]| -> Box<[FrozenEntry]> {
            ffi.iter()
                .map(|entry| {
                    let font = (!entry.font.is_null()).then(|| {
                        // SAFETY: The caller guarantees that the fonts are live.
                        let handle = unsafe { FontHandle::retain(entry.font) };
                        fonts.push(handle.clone());
                        handle
                    });
                    let range_span = entry.range_offset..entry.range_offset + entry.range_count;
                    let enclosing = ranges[range_span.clone()].iter().fold(
                        UnicodeRange {
                            first: u32::MAX,
                            last: 0,
                        },
                        |enclosing, range| UnicodeRange {
                            first: enclosing.first.min(range.first),
                            last: enclosing.last.max(range.last),
                        },
                    );
                    FrozenEntry {
                        font,
                        is_generic: entry.is_generic,
                        ranges: range_span,
                        enclosing: if entry.range_count == 0 {
                            UnicodeRange::EVERYTHING
                        } else {
                            enclosing
                        },
                        pending: (entry.face_id != 0)
                            .then(|| {
                                PendingFontState::from_raw(entry.pending_state).map(|state| (entry.face_id, state))
                            })
                            .flatten(),
                        pending_font: NonNull::new(entry.pending_font).map(|make| PendingFaceFont {
                            make,
                            making: std::sync::Mutex::new(()),
                            font: std::sync::OnceLock::new(),
                        }),
                        wanted: std::sync::atomic::AtomicBool::new(false),
                        loaded: std::sync::OnceLock::new(),
                    }
                })
                .collect()
        };
        let entries = convert_entries(ffi_entries, &ranges);
        let fallback_entries = convert_entries(ffi_fallback_entries, &fallback_ranges);
        if let Some(last_resort) = &last_resort {
            fonts.push(last_resort.clone());
        }

        Self {
            entries,
            fallback_entries,
            ranges,
            fallback_ranges,
            last_resort,
            system_fallback: snapshot.has_system_fallback.then(|| SystemFallbackStyle {
                point_size: snapshot.system_fallback_point_size,
                weight: snapshot.system_fallback_weight,
                width: snapshot.system_fallback_width,
                slope: snapshot.system_fallback_slope,
                features: system_fallback_features.into(),
                variations: variations.into(),
                synthesis: snapshot.system_fallback_synthesis,
            }),
            fonts: fonts.into_boxed_slice(),
            ascii_cache: std::array::from_fn(|_| std::sync::atomic::AtomicU64::new(0)),
            ascii_code_points_resolved_by_first_font: FirstFontAsciiCodePointsMemo::default(),
            invisible_variants: std::sync::Mutex::new(std::collections::HashMap::new()),
            first_available: std::sync::atomic::AtomicU64::new(0),
            beyond_ascii_answers: std::sync::OnceLock::new(),
            fill_generation: std::sync::atomic::AtomicU32::new(0),
        }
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
        let face_style = FfiFaceStyle {
            weight: style.weight,
            width: style.width,
            slope: style.slope,
        };
        let typeface = FontDatabase::of_process().fallback_typeface(
            code_point,
            &base_font.0,
            face_style,
            presentation.is_emoji,
        )?;
        let synthesis_request = FfiFontSynthesisRequest {
            weight: style.weight.into(),
            slope: style.slope.into(),
            oblique_angle: style.synthesis.oblique_angle,
            allows_weight: style.synthesis.allows_weight,
            allows_style: style.synthesis.allows_style,
            allows_small_caps: style.synthesis.allows_small_caps,
        };
        Some(FontHandle(typeface.font(&FfiFontRequest {
            synthesis: typeface.synthesis_for(&synthesis_request, &style.variations),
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
            None => self.resolve_font_for_code_point(code_point, presentation, false),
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
    /// load and for the font that it has by now, where a lookup of a render pass only records that it wants the
    /// face. Call this on the thread of the document.
    pub fn live_font_for_code_point(&self, code_point: u32, presentation: EmojiPresentation) -> Cow<'_, FontHandle> {
        if self.entries.iter().all(|entry| entry.pending.is_none()) {
            return self.font_for_code_point_borrowed(code_point, presentation);
        }
        Self::with_synthetic_small_caps(
            self.resolve_font_for_code_point(code_point, presentation, true),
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

    #[inline(never)]
    fn resolve_font_for_code_point(
        &self,
        code_point: u32,
        presentation: EmojiPresentation,
        live: bool,
    ) -> Cow<'_, FontHandle> {
        let generation = self.fill_generation();
        let presentation_matches = |font: &FontHandle| font.is_emoji_font() == presentation.is_emoji;
        let contains_glyph = |entry: &FrozenEntry, ranges: &[UnicodeRange]| -> bool {
            let Some(font) = entry.font() else { return false };
            if entry.ranges.is_empty() {
                return font.contains_glyph(code_point);
            }
            entry.covers(code_point, ranges) && font.contains_glyph(code_point)
        };

        let mut invisible = false;
        let mut rendering_with_fallback = false;
        let mut author_glyph_match: Option<&FontHandle> = None;
        let mut selected: Option<&FontHandle> = None;

        for entry in &self.entries {
            if let Some((face_id, state)) = if live { entry.pending } else { entry.pending() } {
                if rendering_with_fallback || !entry.covers(code_point, &self.ranges) {
                    continue;
                }
                let (state, font) = if live {
                    // SAFETY: The number names a face that the document registered.
                    match PendingFontState::from_raw(unsafe { ladybird_gfx_pending_face_resolve(face_id) }) {
                        Some(PendingFontState::Failed) | None => continue,
                        Some(state) => (state, entry.live_font()),
                    }
                } else {
                    (state, entry.font.as_ref())
                };
                // NB: A local face that loading resolved gives its glyphs straight away.
                if let Some(font) = font {
                    if !font.contains_glyph(code_point) {
                        continue;
                    }
                    if !presentation.forced || presentation_matches(font) {
                        selected = Some(font);
                        break;
                    }
                    author_glyph_match = author_glyph_match.or(Some(font));
                    continue;
                }
                if !live {
                    self.note_wanted_pending_face(entry, face_id);
                }
                invisible = state == PendingFontState::Invisible;
                // https://drafts.csswg.org/css-fonts-4/#font-display-timeline
                // Doing this must not trigger loads of any of the fallback fonts.
                rendering_with_fallback = true;
                continue;
            }
            if !contains_glyph(entry, &self.ranges) {
                continue;
            }
            let font = entry.font().expect("an entry with a glyph has a font");
            let prefer_emoji = entry.is_generic && presentation.is_emoji;
            if !(presentation.forced || prefer_emoji) || presentation_matches(font) {
                selected = Some(font);
                break;
            }
            author_glyph_match = author_glyph_match.or(Some(font));
        }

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
        // SAFETY: The list is LibGfx's, and the number is all it takes.
        unsafe { ladybird_gfx_process_note_wanted_pending_face(face_id) };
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
    /// `list` must be null or a live list that `ladybird_gfx_frozen_font_list_build` made.
    pub unsafe fn retain(list: *const c_void) -> Self {
        if !list.is_null() {
            // SAFETY: Guaranteed by the caller.
            unsafe { Arc::increment_strong_count(list.cast::<FrozenFontList>()) };
        }
        Self { pointer: list }
    }

    /// # Safety
    ///
    /// `list` must be null or a live list that `ladybird_gfx_frozen_font_list_build` made, with a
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

/// Freezes a completed cascade list. The returned pointer is an `Arc<FrozenFontList>` the caller
/// owns and gives back to `ladybird_gfx_frozen_font_list_release`.
///
/// # Safety
///
/// The arrays and the fonts that the snapshot names must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_gfx_frozen_font_list_build(snapshot: &FfiCascadeSnapshot) -> *const c_void {
    // SAFETY: Guaranteed by the caller.
    let frozen = Arc::new(unsafe { FrozenFontList::from_snapshot(snapshot) });
    Arc::into_raw(frozen).cast()
}

/// # Safety
///
/// `frozen` must be a pointer `ladybird_gfx_frozen_font_list_build` returned and nobody released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_gfx_frozen_font_list_retain(frozen: *const c_void) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Arc::increment_strong_count(frozen.cast::<FrozenFontList>()) };
}

/// # Safety
///
/// `frozen` must be a pointer `ladybird_gfx_frozen_font_list_build` returned and nobody released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_gfx_frozen_font_list_release(frozen: *const c_void) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Arc::decrement_strong_count(frozen.cast::<FrozenFontList>()) };
}

/// # Safety
///
/// Both pointers must name live frozen lists returned by `ladybird_gfx_frozen_font_list_build`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_gfx_frozen_font_lists_equal(list: *const c_void, other: *const c_void) -> bool {
    assert!(
        !list.is_null() && !other.is_null(),
        "frozen font lists must not be null"
    );
    // SAFETY: Both snapshots are live for this call.
    unsafe { (&*list.cast::<FrozenFontList>()).resolves_like(&*other.cast::<FrozenFontList>()) }
}

impl FrozenFontFills {
    /// [`FrozenFontFills::toward`] for two `Gfx::FontCascadeList`s.
    ///
    /// # Safety
    ///
    /// Both pointers must name live `Gfx::FontCascadeList`s.
    pub unsafe fn toward_cascade(list: *const c_void, resolved: *const c_void) -> Option<Self> {
        // SAFETY: Guaranteed by the caller.
        let (list, resolved) = unsafe { (FrozenFontListRef::retain(list), &*resolved.cast::<FrozenFontList>()) };
        Self::toward(list.to_arc()?, resolved)
    }
}

/// Whether loads of the faces the cascade `list` waits on are all that tells it apart from
/// `resolved`, so filling them in makes it select as `resolved` does.
///
/// # Safety
///
/// Both pointers must name live `Gfx::FontCascadeList`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_gfx_font_cascade_list_fills_toward(
    list: *const c_void,
    resolved: *const c_void,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { FrozenFontFills::toward_cascade(list, resolved) }.is_some()
}

/// Requests the load of a face a render pass wanted, and answers whether the face was still around
/// to request. This is the document-thread half of the pending-face handover: a pass records the
/// number, and resolving it here is what starts the fetch, arms the display-period timer and
/// engages the load-event delayer.
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gfx_request_wanted_pending_face(face_id: u64, has_been_retried: bool) -> bool {
    // SAFETY: The id names a face the document registered.
    if unsafe { ladybird_gfx_pending_face_resolve(face_id) } != PENDING_FACE_IS_GONE {
        return true;
    }
    if !has_been_retried {
        // A frozen cascade wants a face once and never again, so a want the document could not
        // act on is lost for good. Keep it for one more drain rather than drop it: the face may
        // only have been out of reach for this one. A want is offered exactly twice, so a face
        // that really is gone cannot make this spin.
        // SAFETY: The list is LibGfx's, and the number is all it takes.
        unsafe { ladybird_gfx_process_requeue_wanted_pending_face(face_id) };
    }
    false
}

/// Requests the loads render passes wanted since the last call, and answers how many faces were
/// still around to request.
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gfx_request_wanted_pending_faces() -> usize {
    take_wanted_pending_faces()
        .into_iter()
        .filter(|(face_id, has_been_retried)| ladybird_gfx_request_wanted_pending_face(*face_id, *has_been_retried))
        .count()
}

/// # Safety
///
/// `frozen` must be a pointer `ladybird_gfx_frozen_font_list_build` returned and nobody released.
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
/// `frozen` must be a pointer `ladybird_gfx_frozen_font_list_build` returned and nobody released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_gfx_frozen_font_list_font(frozen: *const c_void, index: usize) -> *const c_void {
    // SAFETY: Guaranteed by the caller.
    unsafe { &*frozen.cast::<FrozenFontList>() }
        .own_fonts()
        .nth(index)
        .map_or(std::ptr::null(), FontHandle::as_raw)
}

/// Looks a code point up in a cascade, as a render pass does or, for a `live` lookup, as the document does.
/// `Gfx::FontCascadeList` keeps this for its unit tests; Rust code calls the list directly.
///
/// # Safety
///
/// `frozen` must be a pointer `ladybird_gfx_frozen_font_list_build` returned and nobody released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_gfx_frozen_font_list_font_for_code_point(
    frozen: *const c_void,
    code_point: u32,
    is_emoji: bool,
    forced: bool,
    live: bool,
) -> *const c_void {
    assert!(!frozen.is_null(), "FrozenFontList pointer must not be null");
    // SAFETY: The caller guarantees this is a live pointer from `..._build`.
    let list = unsafe { &*frozen.cast::<FrozenFontList>() };
    let presentation = EmojiPresentation { is_emoji, forced };
    let font = if live {
        list.live_font_for_code_point(code_point, presentation)
    } else {
        list.font_for_code_point_borrowed(code_point, presentation)
    };
    // The frozen list owns every font it can answer with, so the borrowed pointer stays live.
    font.as_raw()
}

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
