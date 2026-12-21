/*
 * Copyright (c) 2023, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Atomic.h>
#include <AK/Math.h>
#include <AK/NumericLimits.h>
#include <AK/TypeCasts.h>
#include <AK/Utf16String.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontTable.h>
#include <RustFFI.h>

#include <harfbuzz/hb-aat.h>
#include <harfbuzz/hb-ot.h>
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
bool ladybird_gfx_font_is_emoji_font(void const*);
void const* ladybird_gfx_font_synthetic_small_caps_variant(void const*, u8);
void const* ladybird_gfx_font_emphasis_mark_variant(void const*);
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
    auto const& vertical_metrics = m_typeface->description().vertical_metrics();
    auto units_per_em = static_cast<float>(m_typeface->units_per_em());
    auto font_units_to_pixels = [&](float units) {
        return units / units_per_em * m_pixel_size;
    };

    FontPixelMetrics metrics;
    metrics.ascent = font_units_to_pixels(vertical_metrics.ascender + hb_ot_metrics_get_variation(m_harfbuzz_font, HB_OT_METRICS_TAG_HORIZONTAL_ASCENDER));
    metrics.descent = -font_units_to_pixels(vertical_metrics.descender + hb_ot_metrics_get_variation(m_harfbuzz_font, HB_OT_METRICS_TAG_HORIZONTAL_DESCENDER));
    metrics.line_gap = max(0.0f, font_units_to_pixels(vertical_metrics.line_gap + hb_ot_metrics_get_variation(m_harfbuzz_font, HB_OT_METRICS_TAG_HORIZONTAL_LINE_GAP)));

#ifdef AK_OS_LINUX
    if (m_typeface->system_font_identifier().has_value()) {
        // INTEROP: Use FreeType's enclosing pixel sizes for Linux system fonts with legacy horizontal metrics.
        // https://learn.microsoft.com/en-us/typography/opentype/spec/os2#fsselection
        static constexpr u16 USE_TYPO_METRICS = 1 << 7;
        auto* face = hb_font_get_face(m_harfbuzz_font);
        FontTable os2 { face, FourCC { "OS/2" } };
        FontTable hhea { face, FourCC { "hhea" } };
        auto requested_typo_metrics = os2.contains(62, 2) && (os2.u16_at(62) & USE_TYPO_METRICS);
        auto hhea_has_metrics = hhea.contains(4, 4) && (hhea.i16_at(4) != 0 || hhea.i16_at(6) != 0);
        if (!requested_typo_metrics && hhea_has_metrics) {
            // NB: FreeType rounds the line height to the nearest pixel as a whole, so the line gap is what's left of it
            //     once the ascent and descent take their enclosing pixel sizes.
            auto line_height = AK::round(metrics.ascent + metrics.descent + metrics.line_gap);
            metrics.ascent = AK::ceil(AK::round(metrics.ascent * text_shaping_resolution) / text_shaping_resolution);
            metrics.descent = AK::ceil(AK::round(metrics.descent * text_shaping_resolution) / text_shaping_resolution);
            metrics.line_gap = max(0.0f, line_height - metrics.ascent - metrics.descent);
        }
    }
#endif

    // https://drafts.csswg.org/css-values-4/#ex
    // In the cases where it is impossible or impractical to determine the x-height, a value of 0.5em must be assumed.
    metrics.x_height = m_pixel_size / 2;
    int x_scale = 0;
    int y_scale = 0;
    hb_font_get_scale(m_harfbuzz_font, &x_scale, &y_scale);
    hb_codepoint_t glyph_id = 0;
    hb_glyph_extents_t extents {};
    if (vertical_metrics.x_height != 0) {
        metrics.x_height = font_units_to_pixels(vertical_metrics.x_height + hb_ot_metrics_get_variation(m_harfbuzz_font, HB_OT_METRICS_TAG_X_HEIGHT));
    } else if (y_scale > 0 && hb_font_get_nominal_glyph(m_harfbuzz_font, 'x', &glyph_id) && hb_font_get_glyph_extents(m_harfbuzz_font, glyph_id, &extents) && extents.y_bearing > 0) {
        metrics.x_height = static_cast<float>(extents.y_bearing) * m_pixel_size / static_cast<float>(y_scale);
    }

    // https://drafts.csswg.org/css-values-4/#cap
    // In the cases where it is impossible or impractical to determine the cap-height, the font's ascent must be used.
    // NB: A font whose OS/2 table doesn't give its cap height has it measured from the top of its "H" glyph instead.
    metrics.cap_height = metrics.ascent;
    hb_position_t cap_height = 0;
    if (hb_ot_metrics_get_position(m_harfbuzz_font, HB_OT_METRICS_TAG_CAP_HEIGHT, &cap_height) && cap_height > 0) {
        metrics.cap_height = static_cast<float>(cap_height) / text_shaping_resolution;
    } else if (y_scale > 0 && hb_font_get_nominal_glyph(m_harfbuzz_font, 'H', &glyph_id) && hb_font_get_glyph_extents(m_harfbuzz_font, glyph_id, &extents) && extents.y_bearing > 0) {
        metrics.cap_height = static_cast<float>(extents.y_bearing) * m_pixel_size / static_cast<float>(y_scale);
    }

    // https://learn.microsoft.com/en-us/typography/opentype/spec/base
    hb_position_t alphabetic_baseline = 0;
    if (hb_ot_layout_get_baseline(m_harfbuzz_font, HB_OT_LAYOUT_BASELINE_TAG_ROMAN, HB_DIRECTION_LTR, HB_OT_TAG_DEFAULT_SCRIPT, HB_OT_TAG_DEFAULT_LANGUAGE, &alphabetic_baseline))
        metrics.alphabetic_baseline = static_cast<float>(alphabetic_baseline) / text_shaping_resolution;

    // https://drafts.csswg.org/css-values-4/#ch
    // The advance of the glyph that shaping uses for "0". In the cases where it is impossible or impractical to
    // determine the measure of the "0" glyph, it must be assumed to be 0.5em wide.
    metrics.advance_of_ascii_zero = m_pixel_size / 2;
    if (hb_font_get_nominal_glyph(m_harfbuzz_font, '0', &glyph_id))
        metrics.advance_of_ascii_zero = static_cast<float>(hb_font_get_glyph_h_advance(m_harfbuzz_font, glyph_id)) / text_shaping_resolution;

    auto* face = hb_font_get_face(m_harfbuzz_font);
    auto design_units_to_pixels = m_pixel_size / m_typeface->units_per_em();
    // https://learn.microsoft.com/en-us/typography/opentype/spec/os2#xavgcharwidth
    if (FontTable os2 { face, FourCC { "OS/2" } }; os2.contains(2, 2))
        metrics.average_character_advance = max<i16>(0, os2.i16_at(2)) * design_units_to_pixels;
    // https://learn.microsoft.com/en-us/typography/opentype/spec/hhea
    if (FontTable hhea { face, FourCC { "hhea" } }; hhea.contains(10, 2))
        metrics.maximum_character_advance = hhea.u16_at(10) * design_units_to_pixels;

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

static bool aat_feature_has_selector(hb_face_t* face, hb_aat_layout_feature_type_t type, hb_aat_layout_feature_selector_t selector)
{
    Array<hb_aat_layout_feature_selector_info_t, 16> selectors;
    unsigned start_offset = 0;
    while (true) {
        unsigned count = selectors.size();
        hb_aat_layout_feature_type_get_selector_infos(face, type, start_offset, &count, selectors.data(), nullptr);
        for (unsigned index = 0; index < count; ++index) {
            if (selectors[index].enable == selector)
                return true;
        }
        if (count < selectors.size())
            return false;
        start_offset += count;
    }
}

static bool face_has_aat_feature_type(hb_face_t* face, hb_aat_layout_feature_type_t type)
{
    Array<hb_aat_layout_feature_type_t, 32> types;
    unsigned start_offset = 0;
    while (true) {
        unsigned count = types.size();
        hb_aat_layout_get_feature_types(face, start_offset, &count, types.data());
        for (unsigned index = 0; index < count; ++index) {
            if (types[index] == type)
                return true;
        }
        if (count < types.size())
            return false;
        start_offset += count;
    }
}

// Whether the face substitutes glyphs for the OpenType feature, which HarfBuzz maps to the AAT features of a face that
// has a morx table rather than a GSUB table.
static bool face_supports_caps_feature(hb_face_t* face, FourCC tag)
{
    if (hb_ot_layout_has_substitution(face)) {
        Array<hb_tag_t, 64> tags;
        unsigned start_offset = 0;
        while (true) {
            unsigned count = tags.size();
            hb_ot_layout_table_get_feature_tags(face, HB_OT_TAG_GSUB, start_offset, &count, tags.data());
            for (unsigned index = 0; index < count; ++index) {
                if (tags[index] == tag.to_u32())
                    return true;
            }
            if (count < tags.size())
                return false;
            start_offset += count;
        }
    }
    if (!face_has_table(face, FourCC { "morx" }))
        return false;
    if (tag == FourCC { "smcp" }) {
        return (face_has_aat_feature_type(face, HB_AAT_LAYOUT_FEATURE_TYPE_LOWER_CASE) && aat_feature_has_selector(face, HB_AAT_LAYOUT_FEATURE_TYPE_LOWER_CASE, HB_AAT_LAYOUT_FEATURE_SELECTOR_LOWER_CASE_SMALL_CAPS))
            || (face_has_aat_feature_type(face, HB_AAT_LAYOUT_FEATURE_TYPE_LETTER_CASE) && aat_feature_has_selector(face, HB_AAT_LAYOUT_FEATURE_TYPE_LETTER_CASE, HB_AAT_LAYOUT_FEATURE_SELECTOR_SMALL_CAPS));
    }
    if (tag == FourCC { "c2sc" })
        return face_has_aat_feature_type(face, HB_AAT_LAYOUT_FEATURE_TYPE_UPPER_CASE) && aat_feature_has_selector(face, HB_AAT_LAYOUT_FEATURE_TYPE_UPPER_CASE, HB_AAT_LAYOUT_FEATURE_SELECTOR_UPPER_CASE_SMALL_CAPS);
    return false;
}

SmallCapsSynthesis Font::small_caps_synthesis() const
{
    if (m_synthesis.small_caps != SmallCapsVariant::None)
        return SmallCapsSynthesis::None;

    // NB: font-variant-caps asks for the features, and font-feature-settings can turn them off again. Only the former
    //     decides which letters are drawn as small capitals the face lacks.
    auto is_requested = [&](FourCC tag) {
        return any_of(m_shape_features, [&](ShapeFeature const& feature) {
            return feature.requested_by_font_variant_caps && feature.value != 0 && FourCC { feature.tag } == tag;
        });
    };
    auto turns_off_by_feature_settings = [&](FourCC tag) {
        return any_of(m_shape_features, [&](ShapeFeature const& feature) {
            return feature.set_by_feature_settings && feature.value == 0 && FourCC { feature.tag } == tag;
        });
    };
    auto const smcp = FourCC { "smcp" };
    auto const pcap = FourCC { "pcap" };
    auto const unic = FourCC { "unic" };
    bool wants_small_caps = is_requested(smcp);
    bool wants_petite_caps = is_requested(pcap);
    bool wants_unicase = is_requested(unic);
    if (!wants_small_caps && !wants_petite_caps && !wants_unicase)
        return SmallCapsSynthesis::None;
    bool wants_all_letters = is_requested(FourCC { "c2sc" }) || is_requested(FourCC { "c2pc" });

    auto* face = m_typeface->harfbuzz_typeface();
    auto supports = [&](FourCC tag) { return face_supports_caps_feature(face, tag); };

    // NB: A face that has small capitals draws them for the letters it lacks other forms for, from its small caps
    //     variant, which is no synthesis. A face without them synthesizes them, where font-synthesis-small-caps allows.
    // https://drafts.csswg.org/css-fonts-4/#font-synthesis-small-caps
    if (!m_synthesis.allows_small_caps && !supports(smcp))
        return SmallCapsSynthesis::None;

    // NB: font-feature-settings applies last, so its "smcp" 0 turns off the face's own small capitals, which the
    //     fallbacks below would otherwise draw with.
    // https://drafts.csswg.org/css-fonts-4/#feature-variation-precedence
    if (supports(smcp) && turns_off_by_feature_settings(smcp))
        return SmallCapsSynthesis::None;

    // https://drafts.csswg.org/css-fonts-4/#font-variant-caps-prop
    // "If unicase is specified for a font that doesn't support that feature, the property behaves as if small-caps was
    //  applied only to lowercased uppercase letters."
    if (wants_unicase)
        return supports(unic) ? SmallCapsSynthesis::None : SmallCapsSynthesis::UppercaseLetters;

    // https://drafts.csswg.org/css-fonts-4/#font-variant-caps-prop
    // "If either petite-caps or all-petite-caps is specified for a font that doesn't support these features, the
    //  property behaves as if small-caps or all-small-caps, respectively, had been specified."
    if (wants_petite_caps && supports(pcap) && (!wants_all_letters || supports(FourCC { "c2pc" })))
        return SmallCapsSynthesis::None;
    // NB: The face draws the small capitals that small-caps and all-small-caps ask for with its own features. Those that
    //     petite-caps and all-petite-caps fall back to come from the small caps variant, which turns them on.
    if (!wants_petite_caps && supports(smcp) && (!wants_all_letters || supports(FourCC { "c2sc" })))
        return SmallCapsSynthesis::None;

    // "For backwards compatibility with CSS 2.1, if small-caps or all-small-caps is specified but small-caps glyphs are
    //  not available for a given font, user agents should simulate a small-caps font, for example by taking a normal
    //  font and replacing the glyphs for lowercase letters with scaled versions of the glyphs for uppercase characters
    //  (replacing the glyphs for both upper and lowercase letters in the case of all-small-caps)."
    return wants_all_letters ? SmallCapsSynthesis::AllLetters : SmallCapsSynthesis::LowercaseLetters;
}

NonnullRefPtr<Font> Font::synthetic_small_caps_variant(CaseLanguage case_language) const
{
    auto synthesis = m_synthesis;
    synthesis.case_language = case_language;

    // NB: The variant leaves out the features that font-variant-caps turns on to substitute the face's own small,
    //     petite or unicase capitals for the letters it draws, so that it draws each letter as a small capital once.
    //     Those that font-feature-settings sets stay, as it applies last.
    ShapeFeatures shape_features;
    for (auto const& feature : m_shape_features) {
        auto tag = FourCC { feature.tag };
        bool is_caps_feature = tag == FourCC { "smcp" } || tag == FourCC { "c2sc" } || tag == FourCC { "pcap" } || tag == FourCC { "c2pc" } || tag == FourCC { "unic" };
        if (!is_caps_feature || feature.set_by_feature_settings)
            shape_features.append(feature);
    }

    // NB: A face that has small capitals draws its letters in lowercase with them.
    if (face_supports_caps_feature(m_typeface->harfbuzz_typeface(), FourCC { "smcp" })) {
        synthesis.small_caps = SmallCapsVariant::Native;
        if (!any_of(shape_features, [](ShapeFeature const& feature) { return FourCC { feature.tag } == FourCC { "smcp" }; }))
            shape_features.append({ { 's', 'm', 'c', 'p' }, 1 });
        return derived_variant(m_point_height, shape_features, synthesis);
    }

    // NB: Small capitals are drawn at 70% of the font size, as in other engines.
    static constexpr float small_caps_font_size_multiplier = 0.7f;
    synthesis.small_caps = SmallCapsVariant::Synthesized;
    return derived_variant(m_point_height * small_caps_font_size_multiplier, shape_features, synthesis);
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
    if (m_is_emoji_font.load(AK::MemoryOrder::memory_order_relaxed) == TriState::Unknown) {
        // NOTE: This is a heuristic approach to determine if a font is an emoji font.
        //       AFAIK there is no definitive way to know this from the font data itself.

        // 1. If the family name contains "emoji", it's probably an emoji font.
        bool name_contains_emoji = family().view().contains(u"emoji"sv);

        // 2. Check for color font tables and absence of regular text glyphs.
        auto* hb_font = harfbuzz_font();
        hb_face_t* face = hb_font_get_face(hb_font);

        auto looks_like_text = [&]() {
            hb_codepoint_t uppercase_a_glyph_id = 0;
            hb_codepoint_t lowercase_a_glyph_id = 0;
            bool has_uppercase_a = hb_font_get_nominal_glyph(hb_font, 'A', &uppercase_a_glyph_id);
            bool has_lowercase_a = hb_font_get_nominal_glyph(hb_font, 'a', &lowercase_a_glyph_id);
            return has_uppercase_a && has_lowercase_a;
        }();

        // NB: HarfBuzz validates the entire COLR table when asked about layers or paints.
        //     Checking the table directory avoids paging in megabytes of glyph data during font fallback.
        auto has_color_tables = [&] {
            return face_has_table(face, FourCC { "COLR" })
                || face_has_table(face, FourCC { "SVG " })
                || face_has_table(face, FourCC { "sbix" })
                || (face_has_table(face, FourCC { "CBDT" }) && face_has_table(face, FourCC { "CBLC" }));
        };

        auto verdict = !looks_like_text && (name_contains_emoji || has_color_tables()) ? TriState::True : TriState::False;
        m_is_emoji_font.store(verdict, AK::MemoryOrder::memory_order_relaxed);
        return verdict == TriState::True;
    }

    return m_is_emoji_font.load(AK::MemoryOrder::memory_order_relaxed) == TriState::True;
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
        .small_caps_synthesis = to_underlying(typed_font.small_caps_synthesis()),
        .is_invisible = typed_font.is_invisible(),
        .glyph_count = typed_font.typeface().glyph_count(),
    };
}

// Transfers one reference to the caller.
extern "C" void const* ladybird_gfx_font_synthetic_small_caps_variant(void const* font, u8 case_language)
{
    VERIFY(font);
    VERIFY(case_language <= to_underlying(Gfx::CaseLanguage::Armenian));
    return &static_cast<Gfx::Font const*>(font)->synthetic_small_caps_variant(static_cast<Gfx::CaseLanguage>(case_language)).leak_ref();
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

extern "C" bool ladybird_gfx_font_is_emoji_font(void const* font)
{
    VERIFY(font);
    return static_cast<Gfx::Font const*>(font)->is_emoji_font();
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
