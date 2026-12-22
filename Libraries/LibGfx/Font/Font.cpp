/*
 * Copyright (c) 2023, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/Math.h>
#include <AK/NumericLimits.h>
#include <AK/TypeCasts.h>
#include <AK/Utf16String.h>
#include <LibGfx/Font/Font.h>
#include <RustFFI.h>

#include <harfbuzz/hb.h>

// NB: Rust reads the features of a font as these.
static_assert(sizeof(Gfx::FFI::FfiShapeFeature) == sizeof(Gfx::ShapeFeature));
static_assert(alignof(Gfx::FFI::FfiShapeFeature) == alignof(Gfx::ShapeFeature));
static_assert(offsetof(Gfx::FFI::FfiShapeFeature, tag) == offsetof(Gfx::ShapeFeature, tag));
static_assert(offsetof(Gfx::FFI::FfiShapeFeature, value) == offsetof(Gfx::ShapeFeature, value));
static_assert(offsetof(Gfx::FFI::FfiShapeFeature, set_by_feature_settings) == offsetof(Gfx::ShapeFeature, set_by_feature_settings));
static_assert(offsetof(Gfx::FFI::FfiShapeFeature, requested_by_font_variant_caps) == offsetof(Gfx::ShapeFeature, requested_by_font_variant_caps));
static_assert(IsTriviallyCopyable<Gfx::ShapeFeature>);

extern "C" {
void ladybird_gfx_font_snapshot(void const*, Gfx::FFI::FfiFontSnapshot*);
void const* ladybird_gfx_font_emphasis_mark_variant(void const*);
void const* ladybird_gfx_font_small_caps_variant(void const*, float, Gfx::FFI::FfiShapeFeature const*, size_t, u8, u8);
void ladybird_gfx_font_ref(void const*);
void ladybird_gfx_font_unref(void const*);
}

namespace Gfx {

static Atomic<u64> s_next_id { 1 };

Font::Font(NonnullRefPtr<Typeface const> typeface, float point_width, float point_height, FontVariationSettings const variations, ShapeFeatures const& features, FontSynthesis synthesis, FontMetricsOverrides metrics_overrides, FontPalette palette)
    : m_id(s_next_id.fetch_add(1, AK::MemoryOrder::memory_order_relaxed))
    , m_typeface(move(typeface))
    , m_point_width(point_width)
    , m_point_height(point_height)
    , m_font_variation_settings(move(variations))
    , m_shape_features(features)
    , m_synthesis(synthesis)
    , m_metrics_overrides(metrics_overrides)
    , m_palette(move(palette))
{
    m_pixel_size = m_point_height * (DEFAULT_DPI / POINTS_PER_INCH);
    m_style = m_typeface->style_for_variations(m_font_variation_settings.to_sorted_list());
    m_harfbuzz_font = create_harfbuzz_font();
    m_pixel_metrics = compute_pixel_metrics();
}

FontPixelMetrics Font::compute_pixel_metrics() const
{
    FFI::FfiFontPixelMetrics face_metrics {};
    FFI::font_rust_pixel_metrics(&m_typeface->face(), m_harfbuzz_font, m_pixel_size, m_typeface->system_font_identifier().has_value(), &face_metrics);
    FontPixelMetrics metrics {
        .x_height = face_metrics.x_height,
        .cap_height = face_metrics.cap_height,
        .advance_of_ascii_zero = face_metrics.advance_of_ascii_zero,
        .alphabetic_baseline = face_metrics.alphabetic_baseline,
        .ascent = face_metrics.ascent,
        .descent = face_metrics.descent,
        .line_gap = face_metrics.line_gap,
        .average_character_advance = face_metrics.average_character_advance,
        .maximum_character_advance = face_metrics.maximum_character_advance,
    };

    if (m_metrics_overrides.ascent.has_value())
        metrics.ascent = *m_metrics_overrides.ascent * m_pixel_size;
    if (m_metrics_overrides.descent.has_value())
        metrics.descent = *m_metrics_overrides.descent * m_pixel_size;
    if (m_metrics_overrides.line_gap.has_value())
        metrics.line_gap = *m_metrics_overrides.line_gap * m_pixel_size;

    return metrics;
}

Optional<float> Font::horizontal_advance_of_code_point(u32 code_point) const
{
    hb_codepoint_t glyph_id = 0;
    if (!hb_font_get_nominal_glyph(m_harfbuzz_font, code_point, &glyph_id))
        return {};
    return static_cast<float>(hb_font_get_glyph_h_advance(m_harfbuzz_font, glyph_id)) / text_shaping_resolution;
}

Optional<float> Font::vertical_advance_of_code_point(u32 code_point) const
{
    hb_codepoint_t glyph_id = 0;
    if (!hb_font_get_nominal_glyph(m_harfbuzz_font, code_point, &glyph_id))
        return {};
    // NB: HarfBuzz measures vertical advances downwards as negative.
    auto advance = hb_font_get_glyph_v_advance(m_harfbuzz_font, glyph_id);
    return static_cast<float>(advance < 0 ? -advance : advance) / text_shaping_resolution;
}

// What shaping in Rust needs of the font: its immutable HarfBuzz font and its features, which it lends for as long as
// it lives.
static FFI::FfiShapingFont shaping_font_of(Font const& font)
{
    auto const& features = font.features();
    return {
        .harfbuzz_font = font.harfbuzz_font(),
        .features = reinterpret_cast<FFI::FfiShapeFeature const*>(features.data()),
        .feature_count = features.size(),
        .case_mapping = to_underlying(font.synthesis().small_caps),
        .case_language = to_underlying(font.synthesis().case_language),
    };
}

float Font::width(Utf16View const& view) const
{
    // NB: Shaping takes ASCII text as Latin script and left to right without asking HarfBuzz, so the storage matters.
    if (view.has_latin1_storage()) {
        auto storage = view.has_ascii_storage() ? FFI::TextStorage::Ascii : FFI::TextStorage::Latin1;
        return FFI::ladybird_gfx_font_measure_text_width(shaping_font_of(*this), storage, view.latin1_span().data(), view.length_in_code_units());
    }
    return FFI::ladybird_gfx_font_measure_text_width(shaping_font_of(*this), FFI::TextStorage::Utf16, view.utf16_span().data(), view.length_in_code_units());
}

NonnullRefPtr<Font> Font::invisible_variant() const
{
    return m_typeface->invisible_font(m_point_height, m_font_variation_settings, m_shape_features, m_synthesis, m_metrics_overrides, m_palette);
}

NonnullRefPtr<Font> Font::small_caps_variant(float point_size, ShapeFeatures const& shape_features, SmallCapsVariant variant, CaseLanguage case_language) const
{
    auto synthesis = m_synthesis;
    synthesis.small_caps = variant;
    synthesis.case_language = case_language;
    return derived_variant(point_size, shape_features, synthesis);
}

NonnullRefPtr<Font> Font::with_small_caps_synthesis_allowed(bool allowed) const
{
    auto synthesis = m_synthesis;
    synthesis.allows_small_caps = allowed;
    return derived_variant(m_point_height, m_shape_features, synthesis);
}

NonnullRefPtr<Font> Font::derived_variant(float point_size, ShapeFeatures const& shape_features, FontSynthesis synthesis) const
{
    // NB: A variant of the invisible fallback of a face in its block period must draw nothing either.
    if (m_is_invisible)
        return m_typeface->invisible_font(point_size, m_font_variation_settings, shape_features, synthesis, m_metrics_overrides, m_palette);
    return m_typeface->font(point_size, m_font_variation_settings, shape_features, synthesis, m_metrics_overrides, m_palette);
}

float Font::pixel_size() const
{
    return m_pixel_size;
}

float Font::point_size() const
{
    return m_point_height;
}

void Font::will_be_destroyed() const
{
    m_typeface->forget_font(*this);
}

Font::~Font()
{
    if (m_harfbuzz_font)
        hb_font_destroy(m_harfbuzz_font);
}

static int scale_for_harfbuzz(float pixel_size)
{
    auto scaled_pixel_size = static_cast<double>(pixel_size) * text_shaping_resolution;
    if (__builtin_isnan(scaled_pixel_size))
        return 0;
    if (scaled_pixel_size >= NumericLimits<int>::max())
        return NumericLimits<int>::max();
    if (scaled_pixel_size <= NumericLimits<int>::min())
        return NumericLimits<int>::min();
    return static_cast<int>(scaled_pixel_size);
}

hb_font_t* Font::create_harfbuzz_font() const
{
    auto* font = hb_font_create(typeface().harfbuzz_typeface());
    auto harfbuzz_scale = scale_for_harfbuzz(pixel_size());
    hb_font_set_scale(font, harfbuzz_scale, harfbuzz_scale);
    // HarfBuzz uses ptem for AAT 'trak' table lookup; use CSS pixels instead of physical points here.
    hb_font_set_ptem(font, pixel_size());

    auto variations = m_font_variation_settings.axes;
    if (!variations.is_empty()) {
        Vector<hb_variation_t> hb_list;
        hb_list.ensure_capacity(variations.size());

        for (auto const& axis : variations) {
            hb_list.unchecked_append(hb_variation_t { axis.key.to_u32(), axis.value });
        }

        hb_font_set_variations(font, hb_list.data(), hb_list.size());
    }
    // NB: HarfBuzz slants the glyph outlines and extents it reports, so that text is measured as it's drawn.
    if (m_synthesis.oblique_angle != 0)
        hb_font_set_synthetic_slant(font, AK::tan(AK::to_radians(m_synthesis.oblique_angle)));
    hb_font_make_immutable(font);
    return font;
}

bool Font::is_emoji_font() const
{
    return FFI::face_rust_is_emoji_font(&m_typeface->face(), m_harfbuzz_font);
}

}

extern "C" void ladybird_gfx_font_snapshot(void const* font, Gfx::FFI::FfiFontSnapshot* out_snapshot)
{
    VERIFY(font);
    VERIFY(out_snapshot);
    auto const& typed_font = *static_cast<Gfx::Font const*>(font);
    auto const& metrics = typed_font.pixel_metrics();
    auto bounding_box_of_all_glyphs = typed_font.typeface().bounding_box_in_font_units();
    *out_snapshot = {
        .id = typed_font.id(),
        .shaping = Gfx::shaping_font_of(typed_font),
        .ascent = metrics.ascent,
        .descent = metrics.descent,
        .line_gap = metrics.line_gap,
        .x_height = metrics.x_height,
        .cap_height = metrics.cap_height,
        .alphabetic_baseline = metrics.alphabetic_baseline,
        .zero_advance = metrics.advance_of_ascii_zero,
        .average_character_advance = metrics.average_character_advance,
        .maximum_character_advance = metrics.maximum_character_advance,
        .pixel_size = typed_font.pixel_size(),
        .point_size = typed_font.point_size(),
        .has_bounding_box_of_all_glyphs = !bounding_box_of_all_glyphs.is_empty(),
        .bounding_box_of_all_glyphs = {
            .x_min = bounding_box_of_all_glyphs.x_min,
            .y_min = bounding_box_of_all_glyphs.y_min,
            .x_max = bounding_box_of_all_glyphs.x_max,
            .y_max = bounding_box_of_all_glyphs.y_max,
            .units_per_em = bounding_box_of_all_glyphs.units_per_em,
        },
        .synthetic_slant = hb_font_get_synthetic_slant(typed_font.harfbuzz_font()),
        .has_synthetic_bold = typed_font.synthesis().bold,
        .allows_small_caps_synthesis = typed_font.synthesis().allows_small_caps,
        .is_invisible = typed_font.is_invisible(),
        .glyph_count = typed_font.typeface().glyph_count(),
        .face = const_cast<Gfx::FFI::Face*>(&typed_font.typeface().face()),
    };
}

// Transfers one reference to the caller.
extern "C" void const* ladybird_gfx_font_small_caps_variant(void const* font, float point_size, Gfx::FFI::FfiShapeFeature const* features, size_t feature_count, u8 variant, u8 case_language)
{
    VERIFY(font);
    VERIFY(variant <= to_underlying(Gfx::SmallCapsVariant::Native));
    VERIFY(case_language <= to_underlying(Gfx::CaseLanguage::Armenian));
    Gfx::ShapeFeatures shape_features;
    shape_features.append(reinterpret_cast<Gfx::ShapeFeature const*>(features), feature_count);
    return &static_cast<Gfx::Font const*>(font)->small_caps_variant(point_size, shape_features, static_cast<Gfx::SmallCapsVariant>(variant), static_cast<Gfx::CaseLanguage>(case_language)).leak_ref();
}

// https://drafts.csswg.org/css-text-decor-4/#text-emphasis-style-property
// NB: The marks of a text are drawn at half its font size.
// Transfers one reference to the caller.
extern "C" void const* ladybird_gfx_font_emphasis_mark_variant(void const* raw_font)
{
    VERIFY(raw_font);
    auto const& font = *static_cast<Gfx::Font const*>(raw_font);
    auto variant = font.typeface().font(font.point_size() / 2, font.variation_settings(), font.features(), font.synthesis(), font.metrics_overrides(), font.palette());
    if (font.is_invisible())
        variant = variant->invisible_variant();
    return &variant.leak_ref();
}

extern "C" void ladybird_gfx_font_ref(void const* font)
{
    VERIFY(font);
    static_cast<Gfx::Font const*>(font)->ref();
}

extern "C" void ladybird_gfx_font_unref(void const* font)
{
    VERIFY(font);
    static_cast<Gfx::Font const*>(font)->unref();
}
