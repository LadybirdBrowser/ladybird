/*
 * Copyright (c) 2023, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Font/Font.h>

#include <harfbuzz/hb.h>

namespace Gfx {

// NB: A font lends its lists as the types of C++, and C++ asks for a font with them.
#define ASSERT_SAME_LAYOUT(CppType, RustType)             \
    static_assert(sizeof(CppType) == sizeof(RustType));   \
    static_assert(alignof(CppType) == alignof(RustType)); \
    static_assert(IsTriviallyCopyable<CppType>)
#define ASSERT_SAME_FIELD(CppType, RustType, field)                   \
    static_assert(sizeof(CppType::field) == sizeof(RustType::field)); \
    static_assert(offsetof(CppType, field) == offsetof(RustType, field))

ASSERT_SAME_LAYOUT(FontSynthesis, FFI::FfiFontSynthesis);
ASSERT_SAME_FIELD(FontSynthesis, FFI::FfiFontSynthesis, bold);
ASSERT_SAME_FIELD(FontSynthesis, FFI::FfiFontSynthesis, oblique_angle);
ASSERT_SAME_FIELD(FontSynthesis, FFI::FfiFontSynthesis, small_caps);
ASSERT_SAME_FIELD(FontSynthesis, FFI::FfiFontSynthesis, case_language);
ASSERT_SAME_FIELD(FontSynthesis, FFI::FfiFontSynthesis, allows_small_caps);

ASSERT_SAME_LAYOUT(FontSynthesisRequest, FFI::FfiFontSynthesisRequest);
ASSERT_SAME_FIELD(FontSynthesisRequest, FFI::FfiFontSynthesisRequest, weight);
ASSERT_SAME_FIELD(FontSynthesisRequest, FFI::FfiFontSynthesisRequest, slope);
ASSERT_SAME_FIELD(FontSynthesisRequest, FFI::FfiFontSynthesisRequest, oblique_angle);
ASSERT_SAME_FIELD(FontSynthesisRequest, FFI::FfiFontSynthesisRequest, allows_weight);
ASSERT_SAME_FIELD(FontSynthesisRequest, FFI::FfiFontSynthesisRequest, allows_style);
ASSERT_SAME_FIELD(FontSynthesisRequest, FFI::FfiFontSynthesisRequest, allows_small_caps);

ASSERT_SAME_LAYOUT(ShapeFeature, FFI::FfiShapeFeature);
ASSERT_SAME_FIELD(ShapeFeature, FFI::FfiShapeFeature, tag);
ASSERT_SAME_FIELD(ShapeFeature, FFI::FfiShapeFeature, value);
ASSERT_SAME_FIELD(ShapeFeature, FFI::FfiShapeFeature, set_by_feature_settings);
ASSERT_SAME_FIELD(ShapeFeature, FFI::FfiShapeFeature, requested_by_font_variant_caps);

ASSERT_SAME_LAYOUT(FontVariationAxis, FFI::FfiVariationAxis);
ASSERT_SAME_FIELD(FontVariationAxis, FFI::FfiVariationAxis, tag);
ASSERT_SAME_FIELD(FontVariationAxis, FFI::FfiVariationAxis, value);

ASSERT_SAME_LAYOUT(FontPaletteOverride, FFI::FfiFontPaletteOverride);
ASSERT_SAME_FIELD(FontPaletteOverride, FFI::FfiFontPaletteOverride, index);
ASSERT_SAME_FIELD(FontPaletteOverride, FFI::FfiFontPaletteOverride, color);

#undef ASSERT_SAME_FIELD
#undef ASSERT_SAME_LAYOUT

template<typename T, typename U>
static ReadonlySpan<T> span_as(ReadonlySpan<U> span)
{
    static_assert(sizeof(T) == sizeof(U));
    return { reinterpret_cast<T const*>(span.data()), span.size() };
}

static NonnullRefPtr<Font> make_font(Typeface const& typeface, float point_size, FontVariationSettings const& variations, ShapeFeatures const& shape_features, FontSynthesis synthesis, FontMetricsOverrides const& metrics_overrides, FontPalette const& palette, bool is_invisible)
{
    auto fraction_or_nan = [](Optional<float> fraction) { return fraction.value_or(AK::NaN<float>); };
    FFI::FfiFontRequest request {
        .point_size = point_size,
        .is_invisible = is_invisible,
        .palette_index = palette.index,
        .synthesis = bit_cast<FFI::FfiFontSynthesis>(synthesis),
        .metrics_overrides = {
            .ascent = fraction_or_nan(metrics_overrides.ascent),
            .descent = fraction_or_nan(metrics_overrides.descent),
            .line_gap = fraction_or_nan(metrics_overrides.line_gap),
        },
        .variations = span_as<FFI::FfiVariationAxis>(variations.axes.span()),
        .features = span_as<FFI::FfiShapeFeature>(shape_features.span()),
        .palette_overrides = span_as<FFI::FfiFontPaletteOverride>(palette.overrides.span()),
    };
    return adopt_ref(*const_cast<Font*>(FFI::typeface_rust_font(&typeface, &request)));
}

NonnullRefPtr<Font> Typeface::font(float point_size, FontVariationSettings const& variations, ShapeFeatures const& shape_features, FontSynthesis synthesis, FontMetricsOverrides const& metrics_overrides, FontPalette const& palette) const
{
    return make_font(*this, point_size, variations, shape_features, synthesis, metrics_overrides, palette, false);
}

NonnullRefPtr<Font> Typeface::invisible_font(float point_size, FontVariationSettings const& variations, ShapeFeatures const& shape_features, FontSynthesis synthesis, FontMetricsOverrides const& metrics_overrides, FontPalette const& palette) const
{
    return make_font(*this, point_size, variations, shape_features, synthesis, metrics_overrides, palette, true);
}

FontSynthesis Typeface::synthesis_for(FontSynthesisRequest const& request, FontVariationSettings const& variations) const
{
    FFI::FfiFontSynthesis synthesis;
    FFI::typeface_rust_synthesis_for(this, reinterpret_cast<FFI::FfiFontSynthesisRequest const*>(&request), span_as<FFI::FfiVariationAxis>(variations.axes.span()), &synthesis);
    return bit_cast<FontSynthesis>(synthesis);
}

void Font::ref() const
{
    FFI::font_rust_ref(this);
}

void Font::unref() const
{
    FFI::font_rust_unref(this);
}

FontVariationSettings Font::variation_settings() const
{
    FontVariationSettings settings;
    settings.axes.append(reinterpret_cast<FontVariationAxis const*>(facts().request.variations.data()), facts().request.variations.size());
    return settings;
}

ReadonlySpan<ShapeFeature> Font::features() const
{
    return span_as<ShapeFeature>(facts().request.features);
}

FontMetricsOverrides Font::metrics_overrides() const
{
    auto fraction = [](float fraction) { return __builtin_isnan(fraction) ? Optional<float> {} : fraction; };
    auto const& overrides = facts().request.metrics_overrides;
    return { .ascent = fraction(overrides.ascent), .descent = fraction(overrides.descent), .line_gap = fraction(overrides.line_gap) };
}

FontPalette Font::palette() const
{
    return {
        .index = facts().request.palette_index,
        .overrides = Vector<FontPaletteOverride> { span_as<FontPaletteOverride>(facts().request.palette_overrides) },
    };
}

Optional<float> Font::horizontal_advance_of_code_point(u32 code_point) const
{
    hb_codepoint_t glyph_id = 0;
    if (!hb_font_get_nominal_glyph(harfbuzz_font(), code_point, &glyph_id))
        return {};
    return static_cast<float>(hb_font_get_glyph_h_advance(harfbuzz_font(), glyph_id)) / text_shaping_resolution;
}

Optional<float> Font::vertical_advance_of_code_point(u32 code_point) const
{
    hb_codepoint_t glyph_id = 0;
    if (!hb_font_get_nominal_glyph(harfbuzz_font(), code_point, &glyph_id))
        return {};
    // NB: HarfBuzz measures vertical advances downwards as negative.
    auto advance = hb_font_get_glyph_v_advance(harfbuzz_font(), glyph_id);
    return static_cast<float>(advance < 0 ? -advance : advance) / text_shaping_resolution;
}

bool Font::is_emoji_font() const
{
    return FFI::font_rust_is_emoji_font(this);
}

}
