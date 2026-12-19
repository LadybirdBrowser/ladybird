/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Platform.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#ifdef AK_OS_MACOS
#    include <LibGfx/Font/TypefaceCoreText.h>
#endif
#include <LibWeb/CSS/ComputedStyleWorkingSet.h>
#include <LibWeb/CSS/FontResolution.h>
#include <LibWeb/CSS/StyleValues/KeywordStyleValue.h>
#include <LibWeb/CSS/StyleValues/StyleValueList.h>
#include <LibWeb/Platform/FontPlugin.h>
#include <LibWeb/StyleEngineRustFFI.h>
#include <LibWeb/StyleValueRustFFI.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace Web::CSS {

static unsigned font_width_bucket_from_percentage(double percentage)
{
    // Maps a font-width Percentage to the nearest standard Gfx::FontWidth bucket.

    struct Bucket {
        double percentage;
        unsigned width;
    };
    static constexpr Array<Bucket, 9> buckets = { {
        { 50.0, Gfx::FontWidth::UltraCondensed },
        { 62.5, Gfx::FontWidth::ExtraCondensed },
        { 75.0, Gfx::FontWidth::Condensed },
        { 87.5, Gfx::FontWidth::SemiCondensed },
        { 100.0, Gfx::FontWidth::Normal },
        { 112.5, Gfx::FontWidth::SemiExpanded },
        { 125.0, Gfx::FontWidth::Expanded },
        { 150.0, Gfx::FontWidth::ExtraExpanded },
        { 200.0, Gfx::FontWidth::UltraExpanded },
    } };
    auto best = buckets[0];
    auto best_distance = AK::fabs(percentage - best.percentage);
    for (size_t i = 1; i < buckets.size(); ++i) {
        auto distance = AK::fabs(percentage - buckets[i].percentage);
        if (distance < best_distance) {
            best_distance = distance;
            best = buckets[i];
        }
    }
    return best.width;
}

#ifdef AK_OS_MACOS
static Optional<Utf16FlyString> macos_generic_font_name(Keyword family, StyleEngineFFI::GenericFontLanguage language)
{
    if (family != Keyword::Serif && family != Keyword::SansSerif)
        return {};
    bool serif = family == Keyword::Serif;
    switch (language) {
    case StyleEngineFFI::GenericFontLanguage::SimplifiedChinese:
        return serif ? "Songti SC"_utf16_fly_string : "PingFang SC"_utf16_fly_string;
    case StyleEngineFFI::GenericFontLanguage::TraditionalChinese:
        return serif ? "Songti TC"_utf16_fly_string : "PingFang TC"_utf16_fly_string;
    case StyleEngineFFI::GenericFontLanguage::Japanese:
        return serif ? "Hiragino Mincho ProN"_utf16_fly_string : "Hiragino Sans"_utf16_fly_string;
    case StyleEngineFFI::GenericFontLanguage::Korean:
        return serif ? "AppleMyungjo"_utf16_fly_string : "Apple SD Gothic Neo"_utf16_fly_string;
    case StyleEngineFFI::GenericFontLanguage::Default:
        return {};
    }
    VERIFY_NOT_REACHED();
}

bool generic_font_uses_feature_values_for_family(ComputedFontCacheKey const& key, Utf16FlyString const& family_name)
{
    if (key.generic_font_language == StyleEngineFFI::GenericFontLanguage::Default || Platform::FontPlugin::the().is_layout_test_mode())
        return false;
    if (!key.feature_values[to_underlying(FontResolutionFeatureInput::FontVariantAlternates)]
        && !key.feature_values[to_underlying(FontResolutionFeatureInput::FontPalette)])
        return false;
    return any_of(key.font_families, [&](ComputedFontFamily const& family) {
        if (!family.has<GenericFontFamily>())
            return false;
        auto name = macos_generic_font_name(to_keyword(family.get<GenericFontFamily>()), key.generic_font_language);
        return name.has_value() && name->equals_ignoring_ascii_case(family_name);
    });
}

static Optional<Gfx::SystemUIFontKind> macos_system_ui_font_kind_from_family_name(Utf16FlyString const& family)
{
    if (family.is_one_of("-apple-system"sv, "-apple-system-font"sv, "-webkit-system-font"sv, "system-ui"sv, "ui-sans-serif"sv))
        return Gfx::SystemUIFontKind::System;
    if (family == "ui-serif"sv)
        return Gfx::SystemUIFontKind::Serif;
    if (family == "ui-monospace"sv)
        return Gfx::SystemUIFontKind::Monospace;
    if (family == "ui-rounded"sv)
        return Gfx::SystemUIFontKind::Rounded;
    return {};
}
#endif

// https://drafts.csswg.org/css-fonts-4/#font-synthesis-weight
// How a face of the snapshot registered under `key` is synthesized for the request: never bolder where its font-weight
// descriptor claims bold weights, nor slanted where its font-style descriptor claims a slant, whatever its file holds.
// And always bolder for a bold request where its font-weight descriptor claims only weights lighter than bold, since the
// family as declared then has no bold face, even where its file has a weight axis that goes further.
static Gfx::FontSynthesis synthesis_for_face(FontFaceSnapshot::Face const& face, FontFaceKey const& key, Gfx::Typeface const& typeface, Gfx::FontSynthesisRequest const& request, Gfx::FontVariationSettings const& variations)
{
    auto synthesis = typeface.synthesis_for(request, variations);
    if (!face.weight_descriptor_is_auto)
        synthesis.bold = key.weight.max < 600 && request.allows_weight && request.weight >= 600;
    if (key.slope != 0)
        synthesis.oblique_angle = 0;
    return synthesis;
}

// The palette a font-palette value asks color fonts to be drawn with: which of a font's CPAL palettes, and the colors
// that replace some of its entries.
// https://drafts.csswg.org/css-fonts-4/#font-palette-prop
struct RequestedPalette {
    Parser::ValueParserFFI::FontPaletteValuesBasePalette base {};
    u16 base_index { 0 };
    Vector<Gfx::FontPaletteOverride> overrides;
};

// The palette of its CPAL table that a font is drawn with.
static Gfx::FontPalette palette_for_typeface(Gfx::Typeface const& typeface, RequestedPalette const& requested)
{
    using BasePalette = Parser::ValueParserFFI::FontPaletteValuesBasePalette;
    Optional<u16> index;
    switch (requested.base) {
    case BasePalette::None:
        break;
    // light: Some fonts mark palettes as usable with light backgrounds. This keyword uses the first such palette. If no
    //        palettes are marked, it behaves as normal.
    case BasePalette::Light:
        index = typeface.color_palette_usable_with(Gfx::Typeface::PaletteBackground::Light);
        break;
    // dark: Likewise, for dark backgrounds.
    case BasePalette::Dark:
        index = typeface.color_palette_usable_with(Gfx::Typeface::PaletteBackground::Dark);
        break;
    // https://drafts.csswg.org/css-fonts-4/#descdef-font-palette-values-base-palette
    // If the font does not have a palette at the index, the base palette is the font's default palette.
    case BasePalette::Index:
        if (requested.base_index < typeface.color_palette_count())
            index = requested.base_index;
        break;
    }
    return { .index = index.value_or(0), .overrides = requested.overrides };
}

// The OpenType features a request asks for, and the tags of those among them that only the features enabled by default
// set, with the palette that it draws color fonts with.
struct RequestedShapeFeatures {
    Gfx::ShapeFeatures features;
    Vector<u32, 4> tags_set_by_default;
    RequestedPalette palette;
};

// https://drafts.csswg.org/css-fonts-4/#feature-variation-precedence
static Gfx::ShapeFeatures shape_features_for_face(FontFaceSnapshot::Face const& face, RequestedShapeFeatures const& requested)
{
    if (face.feature_settings.is_empty())
        return requested.features;

    // 7. If the font is defined via an @font-face rule, the font features implied by the font-feature-settings
    //    descriptor in the @font-face rule are applied.
    // NB: Only the features enabled by default come before this step, so the features of later steps keep their values.
    auto features = requested.features;
    for (auto const& setting : face.feature_settings) {
        auto tag = Gfx::FourCC(setting.tag).to_u32();
        auto existing = features.find_if([&](auto const& feature) { return Gfx::FourCC(feature.tag).to_u32() == tag; });
        if (existing == features.end())
            features.append({ { setting.tag[0], setting.tag[1], setting.tag[2], setting.tag[3] }, setting.value });
        else if (requested.tags_set_by_default.contains_slow(tag))
            existing->value = setting.value;
    }
    return features;
}

struct FontFaceSize {
    float points;
    bool apply_size_adjust;
    bool automatic_optical_size;
    // The axes that the font-variation-settings property sets, which no @font-face descriptor changes.
    Vector<Gfx::FourCC, 2> axes_set_by_property;
};

// https://drafts.csswg.org/css-fonts-4/#feature-variation-precedence
static Optional<Gfx::FontVariationSettings> variations_with_face_descriptors(FontFaceSnapshot::Face const& face, FontFaceSize const& size, Gfx::FontVariationSettings const& requested_variations)
{
    // 2. Font variations as enabled by the font-weight, font-width, and font-style properties are applied.
    //    If the selected font is defined in an @font-face rule, then the values applied at this step should be clamped
    //    to the value of the font-weight, font-width, and font-style descriptors in that @font-face rule.
    auto clamps_width = face.width_descriptor.has_value() && !size.axes_set_by_property.contains_slow(Gfx::FourCC("wdth"));
    if (!clamps_width && face.variation_settings.is_empty())
        return {};

    auto variations = requested_variations;
    if (clamps_width) {
        auto width = requested_variations.axes.get(Gfx::FourCC("wdth")).value_or(100);
        variations.set_width(clamp(width, face.width_descriptor->min, face.width_descriptor->max));
    }

    // 6. If the font is defined via an @font-face rule, the font variations implied by the font-variation-settings
    //    descriptor in the @font-face rule are applied.
    // AD-HOC: The spec applies the optical size of font-optical-sizing in a later step, but an "opsz" value of the
    //         descriptor takes precedence over it, as in other browsers. Only the axes of the font-variation-settings
    //         property, which come in a later step, keep their values.
    for (auto const& [tag, value] : face.variation_settings.axes) {
        if (size.axes_set_by_property.contains_slow(tag))
            continue;
        variations.axes.set(tag, value);
    }
    return variations;
}

// What one face of the snapshot renders with. A face still waiting on its load becomes a pending entry: a cascade is
// frozen and laid out on whichever thread resolves it, so the entry reads the snapshot and the typeface the face
// publishes, and only selecting it for a rendered code point, on the document thread, reaches the face, by its number
// through the document's registry.
static RefPtr<Gfx::FontCascadeListBuilder> font_for_face(FontFaceSnapshot::Face const& face, FontFaceKey const& key, FontFaceSize size, Gfx::FontVariationSettings const& requested_variations, RequestedShapeFeatures const& requested_shape_features, Gfx::FontSynthesisRequest const& synthesis_request)
{
    if (face.is_unusable)
        return {};
    auto shape_features = shape_features_for_face(face, requested_shape_features);
    auto point_size = size.points;
    auto adjusted_variations = variations_with_face_descriptors(face, size, requested_variations);
    if (size.apply_size_adjust && face.size_adjust != 1) {
        point_size = clamp(size.points * face.size_adjust, 0.0, CSSPixels::max().to_double() * 0.75);
        if (size.automatic_optical_size && !face.variation_settings.axes.contains(Gfx::FourCC("opsz"))) {
            if (!adjusted_variations.has_value())
                adjusted_variations = requested_variations;
            adjusted_variations->set_optical_sizing(point_size / 0.75f);
        }
    }
    auto const& variations = adjusted_variations.has_value() ? *adjusted_variations : requested_variations;
    auto font_list = Gfx::FontCascadeListBuilder::create();
    if (face.typeface) {
        font_list->add(face.typeface->font(point_size, variations, shape_features, synthesis_for_face(face, key, *face.typeface, synthesis_request, variations), face.metrics_overrides, palette_for_typeface(*face.typeface, requested_shape_features.palette)), face.unicode_ranges);
    } else if (face.has_urls) {
        font_list->add_pending_face(face.unicode_ranges, face.id, face.rendering_state, [face, key, rendering_typeface = face.rendering_typeface, point_size, variations, shape_features, synthesis_request, palette = requested_shape_features.palette]() -> RefPtr<Gfx::Font const> {
            if (auto typeface = rendering_typeface->get())
                return typeface->font(point_size, variations, shape_features, synthesis_for_face(face, key, *typeface, synthesis_request, variations), face.metrics_overrides, palette_for_typeface(*typeface, palette));
            return {};
        });
    }
    if (font_list->is_empty())
        return {};
    return font_list;
}

// Whether the "wght" axis of a request carries the value font-weight applies, rather than one font-variation-settings
// set explicitly.
enum class WeightAxisFollowsFontWeight : u8 {
    No,
    Yes,
};

// https://drafts.csswg.org/css-fonts-4/#apply-font-matching-variations
// If the selected font is defined in an @font-face rule, then the values applied at this step should be clamped to the
// value of the font-weight, font-width, and font-style descriptors in that @font-face rule.
// NB: This returns nothing when clamping leaves the variations as they are.
// FIXME: Clamp the value that font-style applies as well.
static Optional<Gfx::FontVariationSettings> variations_clamped_to_weight_descriptor(Gfx::FontVariationSettings const& variations, WeightAxisFollowsFontWeight weight_axis_follows_font_weight, FontWeightRange weight_range)
{
    if (weight_axis_follows_font_weight == WeightAxisFollowsFontWeight::No)
        return {};
    auto weight = variations.axes.get(Gfx::FourCC("wght"));
    if (!weight.has_value())
        return {};
    auto clamped_weight = clamp(*weight, static_cast<float>(weight_range.min), static_cast<float>(weight_range.max));
    if (clamped_weight == *weight)
        return {};
    auto clamped_variations = variations;
    clamped_variations.set_weight(clamped_weight);
    return clamped_variations;
}

// NB: A face whose font-weight descriptor is auto takes the weights of its font file, which the font clamps to on its
//     own, rather than the range its matching key carries.
static Gfx::FontVariationSettings const& variations_for_face(FontFaceSnapshot::Face const& face, Gfx::FontVariationSettings const& variations, Optional<Gfx::FontVariationSettings> const& clamped_variations)
{
    if (face.weight_descriptor_is_auto || !clamped_variations.has_value())
        return variations;
    return *clamped_variations;
}

struct MatchingFontCandidate {
    FontFaceKey key;
    unsigned width { Gfx::FontWidth::Normal };
    Optional<Gfx::SystemFontFace> system_face {};

    [[nodiscard]] RefPtr<Gfx::FontCascadeListBuilder> font_with_point_size(FontFaceSnapshot const& snapshot, FontFaceSize size, Gfx::FontVariationSettings const& variations, WeightAxisFollowsFontWeight weight_axis_follows_font_weight, RequestedShapeFeatures const& shape_features, Gfx::FontSynthesisRequest const& synthesis_request) const
    {
        if (system_face.has_value()) {
            auto system_typeface = Gfx::FontDatabase::the().load_face(*system_face);
            if (!system_typeface)
                return {};
            auto font_list = Gfx::FontCascadeListBuilder::create();
            font_list->add(system_typeface->font(size.points, variations, shape_features.features, system_typeface->synthesis_for(synthesis_request, variations), {}, palette_for_typeface(*system_typeface, shape_features.palette)));
            return font_list;
        }

        auto const* faces = snapshot.faces(key);
        if (!faces)
            return {};

        auto clamped_variations = variations_clamped_to_weight_descriptor(variations, weight_axis_follows_font_weight, key.weight);
        auto font_list = Gfx::FontCascadeListBuilder::create();
        for (auto const& face : *faces) {
            if (auto face_fonts = font_for_face(face, key, size, variations_for_face(face, variations, clamped_variations), shape_features, synthesis_request)) {
                font_list->extend(move(*face_fonts));
                continue;
            }
            // Unloaded subset face: surface it as a pending entry so the fetch only
            // fires once font_for_code_point() sees a codepoint in its unicode-range.
            if (face.has_urls && face.has_non_default_unicode_range)
                font_list->add_pending_face(face.unicode_ranges, face.id, face.rendering_state);
        }
        if (font_list->is_empty())
            return {};
        return font_list;
    }
};

// Partial implementation of the font-matching algorithm: https://www.w3.org/TR/css-fonts-4/#font-matching-algorithm
// FIXME: This should be replaced by the full CSS font selection algorithm.
// Whether a family name can name the document's own @font-face faces, or only the platform's fonts.
enum class FontFamilySource : u8 {
    AuthorAndSystem,
    SystemOnly,
};

static RefPtr<Gfx::FontCascadeListBuilder> font_matching_algorithm(FontFaceSnapshot const& snapshot, Utf16FlyString const& family_name, int weight, Percentage const& font_width, int slope, FontFaceSize size, Gfx::FontVariationSettings const& variations, WeightAxisFollowsFontWeight weight_axis_follows_font_weight, RequestedShapeFeatures const& shape_features, Gfx::FontSynthesisRequest const& synthesis_request, FontFamilySource source)
{
    // If a font family match occurs, the user agent assembles the set of font faces in that family and then
    // narrows the set to a single face using other font properties in the order given below.
    Vector<MatchingFontCandidate> matching_family_fonts;
    if (source == FontFamilySource::AuthorAndSystem) {
        for (auto const& [key, faces] : snapshot.table()) {
            if (key.family_name.equals_ignoring_ascii_case(family_name)) {
                matching_family_fonts.empend(key);
                matching_family_fonts.last().width = font_width_bucket_from_percentage(key.width);
            }
        }
    }
    auto add_installed_family = [&](Utf16FlyString const& name) {
        Gfx::FontDatabase::the().for_each_face_with_family_name(name, [&](Gfx::SystemFontFace const& face) {
            matching_family_fonts.append({
                .key = {
                    .family_name = name,
                    // FIXME: Support system fonts that have a range of weights, etc.
                    .weight = { static_cast<int>(face.weight), static_cast<int>(face.weight) },
                    .slope = face.slope,
                },
                .width = face.width,
                .system_face = face,
            });
        });
    };
    if (matching_family_fonts.is_empty())
        add_installed_family(family_name);

    // https://drafts.csswg.org/css-fonts-4/#font-matching-algorithm
    // 3. For other family names, the user agent attempts to find the family name among fonts defined via @font-face
    //    rules and then among available installed fonts (this may include font aliases), ...
    // NB: A quoted generic family name, such as "monospace", names a family, so the platform's default font for that
    //     generic family isn't an alias of it.
    if (matching_family_fonts.is_empty()) {
        auto family_name_utf8 = MUST(family_name.view().to_utf8());
        auto keyword = keyword_from_string(family_name_utf8);
        auto names_generic_family = keyword.has_value() && keyword_to_generic_font_family(*keyword).has_value();
        auto alias = names_generic_family ? Optional<Utf16FlyString> {} : Gfx::FontDatabase::the().resolve_family(family_name_utf8, 400, 0);
        if (alias.has_value() && !alias->equals_ignoring_ascii_case(family_name))
            add_installed_family(*alias);
    }

    if (matching_family_fonts.is_empty())
        return {};

    Vector<Parser::ValueParserFFI::FfiFontMatchingCandidate> weighed_candidates;
    weighed_candidates.ensure_capacity(matching_family_fonts.size());
    for (auto const& candidate : matching_family_fonts)
        weighed_candidates.unchecked_append({ candidate.key.weight.min, candidate.key.weight.max, candidate.key.slope, candidate.width });
    Vector<size_t> order;
    order.resize(matching_family_fonts.size());
    auto order_length = Parser::ValueParserFFI::rust_font_matching_order(weighed_candidates.span(), weight, font_width_bucket_from_percentage(font_width.value()), slope, order.span());
    for (auto index : order.span().trim(order_length)) {
        if (auto found_font = matching_family_fonts[index].font_with_point_size(snapshot, size, variations, weight_axis_follows_font_weight, shape_features, synthesis_request))
            return found_font;
    }
    return {};
}

static void const* feature_value_data(ComputedFontCacheKey const& key, FontResolutionFeatureInput input)
{
    auto const& value = key.feature_values[to_underlying(input)];
    return value ? value->rust_style_value_data() : nullptr;
}

// The OpenType features a request asks of the fonts of a family, with the family's @font-feature-values, if any.
static RequestedShapeFeatures shape_features_for(ComputedFontCacheKey const& key, FontFeatureValues const* family_feature_values)
{
    Array<void const*, font_resolution_feature_input_count> values;
    for (size_t index = 0; index < values.size(); ++index)
        values[index] = feature_value_data(key, static_cast<FontResolutionFeatureInput>(index));
    RequestedShapeFeatures features;
    Parser::ValueParserFFI::rust_font_shape_features(
        values.data(), family_feature_values,
        [](void const* family_feature_values, Parser::ValueParserFFI::FontFeatureValuesRuleKind kind, Parser::ValueParserFFI::FfiUtf16View name, size_t* count) -> u32 const* {
            auto values = static_cast<FontFeatureValues const*>(family_feature_values)->features.get({ kind, Utf16FlyString::from_utf16({ reinterpret_cast<char16_t const*>(name.utf16), name.length }) });
            if (!values.has_value())
                return nullptr;
            *count = values->size();
            return values->data();
        },
        &features,
        [](void* features, u32 tag, u32 value, bool set_by_feature_settings, bool requested_by_font_variant_caps, bool set_by_default) {
            auto& requested = *static_cast<RequestedShapeFeatures*>(features);
            auto four_cc = Gfx::FourCC::from_u32(tag);
            requested.features.append({ { four_cc.cc[0], four_cc.cc[1], four_cc.cc[2], four_cc.cc[3] }, value, set_by_feature_settings, requested_by_font_variant_caps });
            if (set_by_default)
                requested.tags_set_by_default.append(tag);
        });
    auto const& palette = key.feature_values[to_underlying(FontResolutionFeatureInput::FontPalette)];
    if (!palette)
        return features;
    using BasePalette = Parser::ValueParserFFI::FontPaletteValuesBasePalette;
    if (palette->is_keyword()) {
        if (palette->to_keyword() == Keyword::Light)
            features.palette.base = BasePalette::Light;
        else if (palette->to_keyword() == Keyword::Dark)
            features.palette.base = BasePalette::Dark;
    } else if (palette->is_custom_ident() && family_feature_values) {
        // <palette-identifier>: This value identifies a CSS-defined palette to use. If no applicable
        // @font-palette-values rule is present, this value behaves as normal.
        if (auto values = family_feature_values->palettes.get(string_from_style_value(*palette)); values.has_value()) {
            features.palette.base = values->base_palette;
            features.palette.base_index = values->base_palette_index;
            features.palette.overrides = values->override_colors;
        }
    }
    return features;
}

// The metric of a font that font-size-adjust normalizes, divided by the font's size, or zero for a font without a size.
static double font_size_adjust_aspect_value(Gfx::Font const& font, FontSizeAdjustMetric metric)
{
    auto font_size = font.pixel_size();
    if (!(font_size > 0))
        return 0;
    auto const& metrics = font.pixel_metrics();

    // https://drafts.csswg.org/css-fonts-5/#font-size-adjust-prop
    switch (metric) {
    case FontSizeAdjustMetric::ExHeight:
        // Normalize the aspect value of the fonts, using the x-height divided by the font size.
        return metrics.x_height / font_size;
    case FontSizeAdjustMetric::CapHeight:
        // Normalize the cap-height of the fonts, using the cap-height by the font size.
        return metrics.cap_height / font_size;
    case FontSizeAdjustMetric::ChWidth:
        // Normalize the horizontal narrow pitch of the fonts, using the advance width of “0” (ZERO, U+0030) divided by
        // the font size.
        return metrics.advance_of_ascii_zero / font_size;
    case FontSizeAdjustMetric::IcWidth:
        // Normalize the horizontal wide pitch of the font, using the advance width of “水” (CJK water ideograph,
        // U+6C34) divided by the font size.
        // NB: Where the font has no such glyph, this assumes 1em, as the ic unit does:
        //     https://drafts.csswg.org/css-values-4/#ic
        return font.horizontal_advance_of_code_point(0x6C34).value_or(font_size) / font_size;
    case FontSizeAdjustMetric::IcHeight:
        // Normalize the vertical wide pitch of the font, using the advance height of “水” (CJK water ideograph,
        // U+6C34) divided by the font size.
        return font.vertical_advance_of_code_point(0x6C34).value_or(font_size) / font_size;
    }
    VERIFY_NOT_REACHED();
}

NonnullRefPtr<Gfx::FontCascadeList const> resolve_font_cascade(FontFaceSnapshot const& snapshot, ComputedFontCacheKey const& key, FontFeatureValuesProvider const& font_feature_values_for_family)
{
    auto const& font_families = key.font_families;
    auto font_size = key.font_size.to_float();
    auto slope = key.font_slope;
    auto font_weight = key.font_weight;
    auto const& font_width = key.font_width;
    auto font_optical_sizing = key.font_optical_sizing;

    // FIXME: We round to int here as that is what is expected by our font infrastructure below
    auto weight = round_to<int>(font_weight);
    // https://drafts.csswg.org/css-fonts-4/#font-synthesis-style
    // "oblique-only: Synthesis of an oblique face is allowed when the requested style is oblique, but not when it is
    // italic."
    auto synthesis_style = (key.font_synthesis >> StyleEngineFFI::FONT_SYNTHESIS_STYLE_SHIFT) & 3;
    Gfx::FontSynthesisRequest synthesis_request {
        .weight = weight,
        .slope = slope,
        // NB: An italic request is synthesized with the default oblique angle.
        .oblique_angle = slope == 2 ? static_cast<float>(key.font_oblique_angle) : 14.0f,
        .allows_weight = !(key.font_synthesis & StyleEngineFFI::FONT_SYNTHESIS_NO_WEIGHT),
        .allows_style = synthesis_style == 0 || (synthesis_style == StyleEngineFFI::FONT_SYNTHESIS_STYLE_OBLIQUE_ONLY && slope == 2),
        .allows_small_caps = !(key.font_synthesis & StyleEngineFFI::FONT_SYNTHESIS_NO_SMALL_CAPS),
    };

    // The size the lookups below select fonts at, which font-size-adjust can change for each family.
    Gfx::FontVariationSettings variation;
    auto weight_axis_follows_font_weight = WeightAxisFollowsFontWeight::Yes;
    // https://drafts.csswg.org/css-fonts-5/#size-adjust-desc
    // The font-size-adjust property cancels the descriptor's scale by normalizing the font's metrics to font-size.
    FontFaceSize face_size { .points = 0, .apply_size_adjust = !key.font_size_adjust.has_value() && !key.is_font_size_adjust_probe, .automatic_optical_size = false, .axes_set_by_property = {} };
    auto select_fonts_at = [&](float font_size_used_value) {
        variation = {};
        face_size.automatic_optical_size = font_optical_sizing == FontOpticalSizing::Auto;
        face_size.axes_set_by_property.clear_with_capacity();
        variation.set_weight(font_weight);
        variation.set_width(font_width.value());

        // NB: The spec recommends that we use the 'used value' of font-size for 'opsz' when font-optical-sizing is 'auto'.
        // FIXME: User agents must not select a value for the "opsz" axis which is not supported by the font used for
        //        rendering the text. This can be accomplished by clamping a chosen value to the range supported by the
        //        font. https://drafts.csswg.org/css-fonts/#font-optical-sizing-def
        if (font_optical_sizing == FontOpticalSizing::Auto)
            variation.set_optical_sizing(font_size_used_value);

        struct FontVariationSettingsTarget {
            Gfx::FontVariationSettings& variation;
            WeightAxisFollowsFontWeight& weight_axis_follows_font_weight;
            bool& automatic_optical_size;
            Vector<Gfx::FourCC, 2>& axes_set_by_property;
        } target { variation, weight_axis_follows_font_weight, face_size.automatic_optical_size, face_size.axes_set_by_property };
        weight_axis_follows_font_weight = WeightAxisFollowsFontWeight::Yes;
        Parser::ValueParserFFI::rust_font_variation_axes(feature_value_data(key, FontResolutionFeatureInput::FontVariationSettings), &target, [](void* target, u32 tag, double value) {
            auto& [variation, weight_axis_follows_font_weight, automatic_optical_size, axes_set_by_property] = *static_cast<FontVariationSettingsTarget*>(target);
            auto four_cc = Gfx::FourCC::from_u32(tag);
            if (four_cc == Gfx::FourCC("wght"))
                weight_axis_follows_font_weight = WeightAxisFollowsFontWeight::No;
            if (four_cc == Gfx::FourCC("opsz"))
                automatic_optical_size = false;
            variation.axes.set(four_cc, value);
            axes_set_by_property.append(four_cc);
        });

        // FIXME: Implement the full font-matching algorithm: https://www.w3.org/TR/css-fonts-4/#font-matching-algorithm
        face_size.points = font_size_used_value * 0.75f;
    };
    select_fonts_at(font_size);

    // https://drafts.csswg.org/css-fonts-5/#font-size-adjust-prop
    // Each font’s used size is normalized to match the chosen font metric to this specified proportion of the computed
    // 'font-size'. In other words, for each glyph, the adjusted font size to use u is calculated as:
    //     u = ( m / m′ ) s
    // where:
    //     s = computed 'font-size' value
    //     m = metric as specified by the 'font-size-adjust' property
    //     m′ = metric as specified in the actual font
    //     u = adjusted font-size to use
    // NB: This measures m′ in the first font each family resolves to, and sizes all of that family's fonts by it.
    auto adjusted_font_size_for = [&](Gfx::Font const& font) -> Optional<float> {
        if (!key.font_size_adjust.has_value())
            return {};
        auto aspect_value = font_size_adjust_aspect_value(font, key.font_size_adjust->metric);
        // ISSUE(6384): If the required font metric cannot be derived from a font, then that font’s size is not adjusted.
        if (!(aspect_value > 0))
            return {};
        auto adjusted_font_size = CSSPixels::nearest_value_for(key.font_size_adjust->value / aspect_value * font_size).to_float();
        if (adjusted_font_size == font_size)
            return {};
        return adjusted_font_size;
    };
    auto with_font_size_adjust = [&](auto find) -> RefPtr<Gfx::FontCascadeListBuilder> {
        auto found_font_list = find();
        if (!key.font_size_adjust.has_value() || !found_font_list)
            return found_font_list;
        Gfx::Font const* first_font = nullptr;
        found_font_list->for_each_font_entry([&](auto const& entry) {
            if (!first_font)
                first_font = entry.font.ptr();
        });
        auto adjusted_font_size = first_font ? adjusted_font_size_for(*first_font) : Optional<float> {};
        if (!adjusted_font_size.has_value())
            return found_font_list;
        select_fonts_at(*adjusted_font_size);
        auto adjusted_font_list = find();
        select_fonts_at(font_size);
        return adjusted_font_list ? adjusted_font_list : found_font_list;
    };

#ifdef AK_OS_MACOS
    auto find_macos_system_ui_font = [&](Gfx::SystemUIFontKind kind, Utf16FlyString const& family) -> RefPtr<Gfx::FontCascadeListBuilder> {
        auto shape_features = shape_features_for(key, &font_feature_values_for_family(family));
        auto typeface = Gfx::TypefaceCoreText::system_ui({ kind, static_cast<u16>(weight), static_cast<u16>(font_width_bucket_from_percentage(font_width.value())), static_cast<u8>(slope) });
        if (!typeface)
            return {};

        auto font_list = Gfx::FontCascadeListBuilder::create();
        font_list->add(typeface->font(face_size.points, variation, shape_features.features, typeface->synthesis_for(synthesis_request, variation), {}, palette_for_typeface(*typeface, shape_features.palette)));
        return font_list;
    };
#endif

    auto find_font = [&](Utf16FlyString const& family, FontFamilySource source = FontFamilySource::AuthorAndSystem) -> RefPtr<Gfx::FontCascadeListBuilder> {
        auto const shape_features = shape_features_for(key, &font_feature_values_for_family(family));

        // OPTIMIZATION: Look for an exact match in loaded fonts first.
        // FIXME: Respect the other font-* descriptors
        FontFaceKey lookup_key {
            .family_name = family,
            .weight = { weight, weight },
            .slope = slope,
            .width = static_cast<int>(font_width.value()),
        };
        if (auto const* faces = source == FontFamilySource::AuthorAndSystem ? snapshot.faces(lookup_key) : nullptr) {
            auto clamped_variations = variations_clamped_to_weight_descriptor(variation, weight_axis_follows_font_weight, lookup_key.weight);
            auto result = Gfx::FontCascadeListBuilder::create();
            for (auto const& face : *faces) {
                if (auto face_fonts = font_for_face(face, lookup_key, face_size, variations_for_face(face, variation, clamped_variations), shape_features, synthesis_request))
                    result->extend(move(*face_fonts));
            }
            if (!result->is_empty())
                return result;
        }

#ifdef AK_OS_MACOS
        // Layout tests render system-ui with the test font, as every other platform does, so their dumps match.
        if (auto system_ui_font_kind = macos_system_ui_font_kind_from_family_name(family); system_ui_font_kind.has_value() && !Platform::FontPlugin::the().is_layout_test_mode()) {
            if (auto system_font = find_macos_system_ui_font(system_ui_font_kind.value(), family))
                return system_font;
        }
#endif

        if (auto found_font = font_matching_algorithm(snapshot, family, weight, font_width, slope, face_size, variation, weight_axis_follows_font_weight, shape_features, synthesis_request, source); found_font && !found_font->is_empty())
            return found_font;

        return {};
    };

    auto find_generic_font = [&](GenericFontFamily family) -> RefPtr<Gfx::FontCascadeListBuilder> {
        auto font_id = to_keyword(family);
#ifdef AK_OS_MACOS
        if (!Platform::FontPlugin::the().is_layout_test_mode()) {
            if (auto name = macos_generic_font_name(font_id, key.generic_font_language); name.has_value()) {
                if (auto font = find_font(*name, FontFamilySource::SystemOnly))
                    return font;
            }
            auto family_name = utf16_fly_string_from_keyword(font_id);
            if (auto kind = macos_system_ui_font_kind_from_family_name(family_name); kind.has_value()) {
                if (auto system_font = find_macos_system_ui_font(*kind, family_name))
                    return system_font;
            }
        }
#endif

        Platform::GenericFont generic_font {};
        switch (font_id) {
        case Keyword::Monospace:
            generic_font = Platform::GenericFont::Monospace;
            break;
        case Keyword::UiMonospace:
            generic_font = Platform::GenericFont::UiMonospace;
            break;
        case Keyword::Serif:
            generic_font = Platform::GenericFont::Serif;
            break;
        case Keyword::Fantasy:
            generic_font = Platform::GenericFont::Fantasy;
            break;
        case Keyword::Math:
            generic_font = Platform::GenericFont::Math;
            break;
        case Keyword::SansSerif:
            generic_font = Platform::GenericFont::SansSerif;
            break;
        case Keyword::UiSerif:
            generic_font = Platform::GenericFont::UiSerif;
            break;
        case Keyword::UiRounded:
            generic_font = Platform::GenericFont::UiRounded;
            break;
        case Keyword::SystemUi:
        case Keyword::UiSansSerif:
            generic_font = Platform::GenericFont::UiSansSerif;
            break;
        case Keyword::Cursive:
            generic_font = Platform::GenericFont::Cursive;
            break;
        default:
            return {};
        }
        // A generic family names one of the platform's fonts, which a page's @font-face rule of the same family name
        // doesn't replace.
        return find_font(Platform::FontPlugin::the().generic_font_name(generic_font), FontFamilySource::SystemOnly);
    };

    auto font_list = Gfx::FontCascadeListBuilder::create();

    using FamilyKind = Gfx::FontCascadeListBuilder::FamilyKind;
    for (auto const& family : font_families) {
        auto other_font_list = with_font_size_adjust([&] {
            if (family.has<GenericFontFamily>())
                return find_generic_font(family.get<GenericFontFamily>());
            return find_font(family.get<ComputedFontFamilyName>().name);
        });

        if (other_font_list)
            font_list->extend(move(*other_font_list), family.has<GenericFontFamily>() ? FamilyKind::Generic : FamilyKind::Named);
    }

    // NB: @font-feature-values can't apply to the default font since it's not loaded from CSS
    auto find_default_font = [&] -> NonnullRefPtr<Gfx::Font> {
        auto font = Platform::FontPlugin::the().default_font(face_size.points, variation, shape_features_for(key, nullptr).features);
        return font->with_small_caps_synthesis_allowed(synthesis_request.allows_small_caps);
    };
    auto default_font = find_default_font();
    if (auto adjusted_font_size = adjusted_font_size_for(*default_font); adjusted_font_size.has_value()) {
        select_fonts_at(*adjusted_font_size);
        default_font = find_default_font();
        select_fonts_at(font_size);
    }
    if (font_list->is_empty()) {
        // NB: When no family in the list matches, use the same generic family as the initial value of font-family.
        if (auto fallback_font_list = with_font_size_adjust([&] { return find_generic_font(GenericFontFamily::Serif); }))
            font_list->extend(move(*fallback_font_list), FamilyKind::Generic);
    }
    if (font_list->is_empty()) {
        // This is needed to make sure we check default font before reaching to emojis.
        font_list->add(*default_font);
    }

    // The default font is already included in the font list, but we explicitly set it
    // as the last-resort font. This ensures that if none of the specified fonts contain
    // the requested code point, there is still a font available to provide a fallback glyph.
    font_list->set_last_resort_font(*default_font);

    if (Platform::FontPlugin::the().is_layout_test_mode()) {
        for (auto font_name : Platform::FontPlugin::the().symbol_font_names()) {
            if (auto other_font_list = with_font_size_adjust([&] { return find_font(font_name); }))
                font_list->extend_fallback(*other_font_list);
        }
    } else {
        // NB: The system fallback is asked for the style the cascade requests, not that of whichever font comes first,
        //     so a face finishing its load leaves it as it was.
        // FIXME: Normalize the size of each system fallback font by font-size-adjust as well, rather than giving it
        //        the requested size.
        Gfx::FontCascadeListBuilder::SystemFallbackRequest request {
            .point_size = face_size.points,
            .weight = static_cast<u16>(clamp(weight, 1, 1000)),
            .width = static_cast<u16>(font_width_bucket_from_percentage(font_width.value())),
            .slope = static_cast<u8>(slope),
            .shape_features = shape_features_for(key, nullptr).features,
            .variations = move(variation),
            .oblique_angle = synthesis_request.oblique_angle,
            .allows_weight_synthesis = synthesis_request.allows_weight,
            .allows_style_synthesis = synthesis_request.allows_style,
            .allows_small_caps_synthesis = synthesis_request.allows_small_caps,
        };
        font_list->set_system_fallback_request(move(request));
    }

    return font_list->build();
}

Vector<ComputedFontFamily> computed_font_families_from_style_value(StyleValue const& font_family)
{
    Vector<ComputedFontFamily> font_families;
    auto const& values = font_family.as_value_list().values();
    font_families.ensure_capacity(values.size());
    for (auto const& value : values) {
        if (value->is_keyword()) {
            auto generic_family = keyword_to_generic_font_family(value->to_keyword());
            VERIFY(generic_family.has_value());
            font_families.unchecked_append(generic_family.release_value());
        } else {
            font_families.unchecked_append(ComputedFontFamilyName {
                .name = string_from_style_value(value),
                .syntax = value->is_string() ? ComputedFontFamilySyntax::String : ComputedFontFamilySyntax::CustomIdent,
            });
        }
    }
    return font_families;
}

NonnullRefPtr<Gfx::FontCascadeList const> FontCascadeMemo::resolve(FontFaceSnapshot const& snapshot, ComputedFontCacheKey const& key, FontFeatureValuesProvider const& font_feature_values_for_family) const
{
    MutexLocker locker(m_mutex);
    // A style update that flew resolves against the snapshot it was sealed with, which a change to the
    // @font-face table beside it leaves older than the memo. Where the memo keeps a cascade that answers for that
    // table as well, it is the answer; any other answer is the transaction's own, and stays out of the memo.
    if (snapshot.generation() < m_generation) {
        if (auto font_list = cascade_resolved_by(snapshot.generation(), key))
            return font_list.release_nonnull();
        auto font_list = resolve_font_cascade(snapshot, key, font_feature_values_for_family);
        m_resolutions_against_older_tables.append({ key, font_list });
        return font_list;
    }
    return resolve_into_memo(snapshot, key, font_feature_values_for_family);
}

NonnullRefPtr<Gfx::FontCascadeList const> FontCascadeMemo::resolve_for_fork(FontFaceSnapshot const& snapshot, ComputedFontCacheKey const& key, FontFeatureValuesProvider const& font_feature_values_for_family) const
{
    MutexLocker locker(m_mutex);
    if (snapshot.generation() < m_generation) {
        if (auto font_list = cascade_resolved_by(snapshot.generation(), key))
            return font_list.release_nonnull();
        return resolve_font_cascade(snapshot, key, font_feature_values_for_family);
    }
    return resolve_into_memo(snapshot, key, font_feature_values_for_family);
}

NonnullRefPtr<Gfx::FontCascadeList const> FontCascadeMemo::resolve_into_memo(FontFaceSnapshot const& snapshot, ComputedFontCacheKey const& key, FontFeatureValuesProvider const& font_feature_values_for_family) const
{
    VERIFY(snapshot.generation() >= m_generation);
    m_generation = snapshot.generation();
    auto const& cascade = m_cascades.ensure(key, [&] {
        return MemoizedCascade { resolve_font_cascade(snapshot, key, font_feature_values_for_family), m_generation };
    });
    return cascade.font_list;
}

RefPtr<Gfx::FontCascadeList const> FontCascadeMemo::cascade_resolved_by(u64 generation, ComputedFontCacheKey const& key) const
{
    // NB: Each change to the @font-face table since a cascade was resolved forgot it unless it resolves the same under
    //     the changed table, so a cascade the memo keeps answers for every table from the one it was resolved against
    //     on. A transaction that flew, or a fork of the render state, then names the same cascade as the memo.
    auto it = m_cascades.find(key);
    if (it == m_cascades.end() || it->value.resolved_at_generation > generation)
        return {};
    return it->value.font_list;
}

void FontCascadeMemo::forget_matching(u64 environment_generation, Function<bool(ComputedFontCacheKey const&, NonnullRefPtr<Gfx::FontCascadeList const> const&)> const& predicate)
{
    // NB: The memo may hold the last reference to a cascade it forgets, whose destructor runs outside the lock.
    Vector<NonnullRefPtr<Gfx::FontCascadeList const>> forgotten;
    MutexLocker locker(m_mutex);
    VERIFY(environment_generation > m_generation);
    m_generation = environment_generation;
    m_cascades.remove_all_matching([&](auto const& key, auto const& cascade) {
        if (!predicate(key, cascade.font_list))
            return false;
        forgotten.append(cascade.font_list);
        return true;
    });
}

Vector<FontCascadeMemo::ResolutionAgainstOlderTable> FontCascadeMemo::take_resolutions_against_older_tables() const
{
    MutexLocker locker(m_mutex);
    return exchange(m_resolutions_against_older_tables, {});
}

bool FontCascadeMemo::adopt_resolution_against_older_table(FontFaceSnapshot const& snapshot, ResolutionAgainstOlderTable const& resolution, FontFeatureValuesProvider const& font_feature_values_for_family) const
{
    MutexLocker locker(m_mutex);
    VERIFY(snapshot.generation() >= m_generation);
    if (auto it = m_cascades.find(resolution.key); it != m_cascades.end())
        return it->value.font_list.ptr() == resolution.font_list.ptr();
    // NB: No element holds a cascade of the memo for the request yet, so the one the transaction resolved, where it
    //     answers the same under the newest table, is the memo's answer from here on, and the elements holding it keep
    //     it.
    m_generation = snapshot.generation();
    auto font_list = resolve_font_cascade(snapshot, resolution.key, font_feature_values_for_family);
    auto adopted = font_list->equals(*resolution.font_list);
    m_cascades.set(resolution.key, MemoizedCascade { adopted ? resolution.font_list : move(font_list), m_generation });
    return adopted;
}

}

namespace Web::CSS {

enum class ResolvedFor : u8 {
    Engine,
    Fork,
};

static StyleEngineFFI::FfiResolvedFont resolve_font_for_style_engine(void const* memo, void const* snapshot, StyleEngineFFI::FfiFontResolutionRequest request, ResolvedFor resolved_for)
{
    auto value_of = [](StyleEngineFFI::FfiHostHandle handle) {
        return StyleValue::adopt_rust_style_value_data(StyleValueFFI::rust_style_value_retain(reinterpret_cast<StyleValueFFI::StyleValueData const*>(handle)));
    };
    auto font_family = value_of(request.font_family);
    ComputedFontCacheKey key {
        .font_families = computed_font_families_from_style_value(*font_family),
        .font_optical_sizing = static_cast<FontOpticalSizing>(request.font_optical_sizing),
        .generic_font_language = request.generic_font_language,
        .font_size = CSSPixels::from_raw(request.font_size_raw),
        .font_slope = request.font_slope,
        .font_weight = request.font_weight,
        .font_width = Percentage(request.font_width),
        .feature_values = {},
        .font_feature_values_scope = TreeScopeID { request.font_feature_values_scope },
        .font_oblique_angle = request.font_oblique_angle,
        .font_synthesis = request.font_synthesis,
        .is_font_size_adjust_probe = request.font_size_adjust == StyleEngineFFI::FontSizeAdjustKind::FromFont,
    };
    if (request.font_size_adjust == StyleEngineFFI::FontSizeAdjustKind::Number)
        key.font_size_adjust = FontSizeAdjust { static_cast<FontSizeAdjustMetric>(request.font_size_adjust_metric), request.font_size_adjust_value };
    // The engine names a value for each feature input whose property does not have its initial value.
    for (size_t index = 0; index < key.feature_values.size(); ++index) {
        if (auto handle = request.font_feature_values[index])
            key.feature_values[index] = value_of(handle);
    }
    auto const& font_faces = *static_cast<FontFaceSnapshot const*>(snapshot);
    auto const& cascade_memo = *static_cast<FontCascadeMemo const*>(memo);
    FontFeatureValuesProvider font_feature_values_for_family = [&](Utf16FlyString const& family) -> FontFeatureValues const& { return font_faces.font_feature_values(key.font_feature_values_scope, family); };
    auto resolve = [&] {
        return resolved_for == ResolvedFor::Fork
            ? cascade_memo.resolve_for_fork(font_faces, key, font_feature_values_for_family)
            : cascade_memo.resolve(font_faces, key, font_feature_values_for_family);
    };
    auto font_list = resolve();
    double font_size_adjust_from_font = 0;
    if (request.font_size_adjust == StyleEngineFFI::FontSizeAdjustKind::FromFont) {
        // https://drafts.csswg.org/css-fonts-5/#valdef-font-size-adjust-from-font
        // Computes to the <number> corresponding to the specified metric of the first available font, if it exists.
        // Otherwise, the same as none.
        // NB: The element's other fonts are then sized by that number.
        auto metric = static_cast<FontSizeAdjustMetric>(request.font_size_adjust_metric);
        font_size_adjust_from_font = font_size_adjust_aspect_value(font_list->first_available_font(), metric);
        if (font_size_adjust_from_font > 0)
            key.font_size_adjust = FontSizeAdjust { metric, font_size_adjust_from_font };
        key.is_font_size_adjust_probe = false;
        font_list = resolve();
    }
    // The metric probe must not load a face: the first available font answers without one.
    auto const& first_available_font = font_list->first_available_font();
    auto const metrics = first_available_font.pixel_metrics();
    // NB: The engine takes over a reference to the cascade, which its resolver cache holds for as long as it answers
    //     with the cascade.
    font_list->ref();
    return {
        // Handles, not pointers: the engine names these host objects and hands them back here.
        .first_available_font = reinterpret_cast<StyleEngineFFI::FfiHostHandle>(&first_available_font),
        .font_cascade_list = reinterpret_cast<StyleEngineFFI::FfiHostHandle>(font_list.ptr()),
        .ascent = metrics.ascent,
        .descent = metrics.descent,
        .line_gap = metrics.line_gap,
        .x_height = metrics.x_height,
        .cap_height = metrics.cap_height,
        .zero_advance = metrics.advance_of_ascii_zero,
        .font_size_adjust_from_font = font_size_adjust_from_font,
    };
}

}

// The style engine resolves a font through this, with nothing but the table and memo it was given and the request: the
// request's family is an opaque handle the engine holds, which becomes a value again here. It takes over a reference
// to the cascade.
extern "C" Web::CSS::StyleEngineFFI::FfiResolvedFont web_css_resolve_font(void const* memo, void const* snapshot, Web::CSS::StyleEngineFFI::FfiFontResolutionRequest request)
{
    return Web::CSS::resolve_font_for_style_engine(memo, snapshot, request, Web::CSS::ResolvedFor::Engine);
}

// A fork of the render state resolves a font through this, as the engine does, taking over a reference to the cascade.
extern "C" WEB_API Web::CSS::StyleEngineFFI::FfiResolvedFont web_css_resolve_font_for_fork(void const* memo, void const* snapshot, Web::CSS::StyleEngineFFI::FfiFontResolutionRequest request);

extern "C" Web::CSS::StyleEngineFFI::FfiResolvedFont web_css_resolve_font_for_fork(void const* memo, void const* snapshot, Web::CSS::StyleEngineFFI::FfiFontResolutionRequest request)
{
    return Web::CSS::resolve_font_for_style_engine(memo, snapshot, request, Web::CSS::ResolvedFor::Fork);
}

// A fork of the render state takes its own reference to the font objects the style engine holds.
extern "C" WEB_API void web_css_font_face_snapshot_reference(void const*);
extern "C" WEB_API void web_css_font_cascade_memo_reference(void const*);

extern "C" void web_css_font_face_snapshot_reference(void const* snapshot)
{
    static_cast<Web::CSS::FontFaceSnapshot const*>(snapshot)->ref();
}

extern "C" void web_css_font_cascade_memo_reference(void const* memo)
{
    static_cast<Web::CSS::FontCascadeMemo const*>(memo)->ref();
}

extern "C" void web_css_font_face_snapshot_unreference(void const* snapshot)
{
    static_cast<Web::CSS::FontFaceSnapshot const*>(snapshot)->unref();
}

extern "C" void web_css_font_cascade_memo_unreference(void const* memo)
{
    static_cast<Web::CSS::FontCascadeMemo const*>(memo)->unref();
}
