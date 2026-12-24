/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, sin-ack <sin-ack@protonmail.com>
 * Copyright (c) 2024-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Array.h>
#include <AK/StdLibExtras.h>
#include <LibUnicode/CharacterTypes.h>
#include <LibUnicode/Normalize.h>
#include <LibUnicode/TextMapping.h>
#include <RustFFI.h>
#include <harfbuzz/hb-aat.h>
#include <harfbuzz/hb-ot.h>
#include <harfbuzz/hb.h>

// The Unicode lookups that shaping in Rust makes. Declared here so that each definition has a previous declaration.
extern "C" {
bool ladybird_gfx_code_point_has_cursive_script_extension(u32);
bool ladybird_gfx_code_point_is_default_ignorable(u32);
u32 ladybird_gfx_single_nfc_character(u16 const*, size_t);
}

// Whether one of the script extensions of the code point is a cursive script:
// https://drafts.csswg.org/css-text-3/#cursive-script
extern "C" bool ladybird_gfx_code_point_has_cursive_script_extension(u32 code_point)
{
    static auto const cursive_scripts = [] {
        constexpr Array names { "Arab"sv, "Rohg"sv, "Mand"sv, "Mong"sv, "Nkoo"sv, "Phag"sv, "Syrc"sv };
        Array<Unicode::Script, names.size()> scripts;
        for (size_t i = 0; i < names.size(); ++i)
            scripts[i] = Unicode::script_from_string(names[i]).release_value();
        return scripts;
    }();
    return any_of(cursive_scripts, [&](auto script) { return Unicode::code_point_has_script_extension(code_point, script); });
}

extern "C" bool ladybird_gfx_code_point_is_default_ignorable(u32 code_point)
{
    return Unicode::code_point_has_default_ignorable_code_point_property(code_point);
}

extern "C" u32 ladybird_gfx_single_nfc_character(u16 const* text, size_t length)
{
    auto normalized = Unicode::normalize(Utf16View { reinterpret_cast<char16_t const*>(text), length }, Unicode::NormalizationForm::NFC);
    auto view = normalized.utf16_view();
    return view.length_in_code_points() == 1 ? view.code_point_at(0) : 0;
}

// The text in the case of the mapping, as the locale maps it, which a small caps variant shapes. Defined in the
// namespace of its declaration in RustFFI.h, whose copy of UnicodeTextMappingOutput it takes.
namespace Gfx::FFI {

extern "C" void ladybird_gfx_apply_case_mapping(u16 const* text, size_t length, u8 mapping, u16 const* locale, size_t locale_length, UnicodeTextMappingOutput output)
{
    unicode_apply_case_mapping(text, length, mapping, locale, locale_length, false, { output.context, output.allocate_text, output.append_edit });
}

}

// The HarfBuzz types and values that the Rust crate declares to call HarfBuzz with (Libraries/LibGfx/Rust/src/harfbuzz.rs),
// checked against the headers of the HarfBuzz that LibGfx links.
static_assert(sizeof(Gfx::FFI::HbGlyphInfo) == sizeof(hb_glyph_info_t));
static_assert(alignof(Gfx::FFI::HbGlyphInfo) == alignof(hb_glyph_info_t));
static_assert(IsSame<decltype(Gfx::FFI::HbGlyphInfo::codepoint), decltype(hb_glyph_info_t::codepoint)>);
static_assert(IsSame<decltype(Gfx::FFI::HbGlyphInfo::mask), decltype(hb_glyph_info_t::mask)>);
static_assert(IsSame<decltype(Gfx::FFI::HbGlyphInfo::cluster), decltype(hb_glyph_info_t::cluster)>);
static_assert(offsetof(Gfx::FFI::HbGlyphInfo, codepoint) == offsetof(hb_glyph_info_t, codepoint));
static_assert(offsetof(Gfx::FFI::HbGlyphInfo, mask) == offsetof(hb_glyph_info_t, mask));
static_assert(offsetof(Gfx::FFI::HbGlyphInfo, cluster) == offsetof(hb_glyph_info_t, cluster));
static_assert(offsetof(Gfx::FFI::HbGlyphInfo, var1) == offsetof(hb_glyph_info_t, var1));
static_assert(offsetof(Gfx::FFI::HbGlyphInfo, var2) == offsetof(hb_glyph_info_t, var2));

static_assert(sizeof(Gfx::FFI::HbGlyphPosition) == sizeof(hb_glyph_position_t));
static_assert(alignof(Gfx::FFI::HbGlyphPosition) == alignof(hb_glyph_position_t));
static_assert(IsSame<decltype(Gfx::FFI::HbGlyphPosition::x_advance), decltype(hb_glyph_position_t::x_advance)>);
static_assert(IsSame<decltype(Gfx::FFI::HbGlyphPosition::y_advance), decltype(hb_glyph_position_t::y_advance)>);
static_assert(IsSame<decltype(Gfx::FFI::HbGlyphPosition::x_offset), decltype(hb_glyph_position_t::x_offset)>);
static_assert(IsSame<decltype(Gfx::FFI::HbGlyphPosition::y_offset), decltype(hb_glyph_position_t::y_offset)>);
static_assert(offsetof(Gfx::FFI::HbGlyphPosition, x_advance) == offsetof(hb_glyph_position_t, x_advance));
static_assert(offsetof(Gfx::FFI::HbGlyphPosition, y_advance) == offsetof(hb_glyph_position_t, y_advance));
static_assert(offsetof(Gfx::FFI::HbGlyphPosition, x_offset) == offsetof(hb_glyph_position_t, x_offset));
static_assert(offsetof(Gfx::FFI::HbGlyphPosition, y_offset) == offsetof(hb_glyph_position_t, y_offset));
static_assert(offsetof(Gfx::FFI::HbGlyphPosition, var) == offsetof(hb_glyph_position_t, var));

static_assert(sizeof(Gfx::FFI::HbFeature) == sizeof(hb_feature_t));
static_assert(alignof(Gfx::FFI::HbFeature) == alignof(hb_feature_t));
static_assert(IsSame<decltype(Gfx::FFI::HbFeature::tag), decltype(hb_feature_t::tag)>);
static_assert(IsSame<decltype(Gfx::FFI::HbFeature::value), decltype(hb_feature_t::value)>);
static_assert(IsSame<decltype(Gfx::FFI::HbFeature::start), decltype(hb_feature_t::start)>);
static_assert(IsSame<decltype(Gfx::FFI::HbFeature::end), decltype(hb_feature_t::end)>);
static_assert(offsetof(Gfx::FFI::HbFeature, tag) == offsetof(hb_feature_t, tag));
static_assert(offsetof(Gfx::FFI::HbFeature, value) == offsetof(hb_feature_t, value));
static_assert(offsetof(Gfx::FFI::HbFeature, start) == offsetof(hb_feature_t, start));
static_assert(offsetof(Gfx::FFI::HbFeature, end) == offsetof(hb_feature_t, end));

static_assert(sizeof(Gfx::FFI::HbGlyphExtents) == sizeof(hb_glyph_extents_t));
static_assert(alignof(Gfx::FFI::HbGlyphExtents) == alignof(hb_glyph_extents_t));
static_assert(IsSame<decltype(Gfx::FFI::HbGlyphExtents::x_bearing), decltype(hb_glyph_extents_t::x_bearing)>);
static_assert(IsSame<decltype(Gfx::FFI::HbGlyphExtents::y_bearing), decltype(hb_glyph_extents_t::y_bearing)>);
static_assert(IsSame<decltype(Gfx::FFI::HbGlyphExtents::width), decltype(hb_glyph_extents_t::width)>);
static_assert(IsSame<decltype(Gfx::FFI::HbGlyphExtents::height), decltype(hb_glyph_extents_t::height)>);
static_assert(offsetof(Gfx::FFI::HbGlyphExtents, x_bearing) == offsetof(hb_glyph_extents_t, x_bearing));
static_assert(offsetof(Gfx::FFI::HbGlyphExtents, y_bearing) == offsetof(hb_glyph_extents_t, y_bearing));
static_assert(offsetof(Gfx::FFI::HbGlyphExtents, width) == offsetof(hb_glyph_extents_t, width));
static_assert(offsetof(Gfx::FFI::HbGlyphExtents, height) == offsetof(hb_glyph_extents_t, height));

static_assert(sizeof(Gfx::FFI::HbDrawState) == sizeof(hb_draw_state_t));
static_assert(alignof(Gfx::FFI::HbDrawState) == alignof(hb_draw_state_t));
static_assert(IsSame<decltype(Gfx::FFI::HbDrawState::path_open), decltype(hb_draw_state_t::path_open)>);
static_assert(IsSame<decltype(Gfx::FFI::HbDrawState::current_x), decltype(hb_draw_state_t::current_x)>);
static_assert(IsSame<decltype(Gfx::FFI::HbDrawState::current_y), decltype(hb_draw_state_t::current_y)>);
static_assert(offsetof(Gfx::FFI::HbDrawState, path_open) == offsetof(hb_draw_state_t, path_open));
static_assert(offsetof(Gfx::FFI::HbDrawState, path_start_x) == offsetof(hb_draw_state_t, path_start_x));
static_assert(offsetof(Gfx::FFI::HbDrawState, path_start_y) == offsetof(hb_draw_state_t, path_start_y));
static_assert(offsetof(Gfx::FFI::HbDrawState, current_x) == offsetof(hb_draw_state_t, current_x));
static_assert(offsetof(Gfx::FFI::HbDrawState, current_y) == offsetof(hb_draw_state_t, current_y));
static_assert(offsetof(Gfx::FFI::HbDrawState, reserved) == offsetof(hb_draw_state_t, reserved1));

static_assert(sizeof(Gfx::FFI::HbOtMathGlyphVariant) == sizeof(hb_ot_math_glyph_variant_t));
static_assert(alignof(Gfx::FFI::HbOtMathGlyphVariant) == alignof(hb_ot_math_glyph_variant_t));
static_assert(IsSame<decltype(Gfx::FFI::HbOtMathGlyphVariant::glyph), decltype(hb_ot_math_glyph_variant_t::glyph)>);
static_assert(IsSame<decltype(Gfx::FFI::HbOtMathGlyphVariant::advance), decltype(hb_ot_math_glyph_variant_t::advance)>);
static_assert(offsetof(Gfx::FFI::HbOtMathGlyphVariant, glyph) == offsetof(hb_ot_math_glyph_variant_t, glyph));
static_assert(offsetof(Gfx::FFI::HbOtMathGlyphVariant, advance) == offsetof(hb_ot_math_glyph_variant_t, advance));

static_assert(sizeof(Gfx::FFI::HbOtMathGlyphPart) == sizeof(hb_ot_math_glyph_part_t));
static_assert(alignof(Gfx::FFI::HbOtMathGlyphPart) == alignof(hb_ot_math_glyph_part_t));
static_assert(IsSame<decltype(Gfx::FFI::HbOtMathGlyphPart::glyph), decltype(hb_ot_math_glyph_part_t::glyph)>);
static_assert(IsSame<decltype(Gfx::FFI::HbOtMathGlyphPart::start_connector_length), decltype(hb_ot_math_glyph_part_t::start_connector_length)>);
static_assert(IsSame<decltype(Gfx::FFI::HbOtMathGlyphPart::end_connector_length), decltype(hb_ot_math_glyph_part_t::end_connector_length)>);
static_assert(IsSame<decltype(Gfx::FFI::HbOtMathGlyphPart::full_advance), decltype(hb_ot_math_glyph_part_t::full_advance)>);
static_assert(offsetof(Gfx::FFI::HbOtMathGlyphPart, glyph) == offsetof(hb_ot_math_glyph_part_t, glyph));
static_assert(offsetof(Gfx::FFI::HbOtMathGlyphPart, start_connector_length) == offsetof(hb_ot_math_glyph_part_t, start_connector_length));
static_assert(offsetof(Gfx::FFI::HbOtMathGlyphPart, end_connector_length) == offsetof(hb_ot_math_glyph_part_t, end_connector_length));
static_assert(offsetof(Gfx::FFI::HbOtMathGlyphPart, full_advance) == offsetof(hb_ot_math_glyph_part_t, full_advance));
static_assert(offsetof(Gfx::FFI::HbOtMathGlyphPart, flags) == offsetof(hb_ot_math_glyph_part_t, flags));

static_assert(sizeof(Gfx::FFI::HbOtNameEntry) == sizeof(hb_ot_name_entry_t));
static_assert(alignof(Gfx::FFI::HbOtNameEntry) == alignof(hb_ot_name_entry_t));
static_assert(IsSame<decltype(Gfx::FFI::HbOtNameEntry::name_id), decltype(hb_ot_name_entry_t::name_id)>);
static_assert(offsetof(Gfx::FFI::HbOtNameEntry, name_id) == offsetof(hb_ot_name_entry_t, name_id));
static_assert(offsetof(Gfx::FFI::HbOtNameEntry, language) == offsetof(hb_ot_name_entry_t, language));

static_assert(sizeof(Gfx::FFI::HbOtVarAxisInfo) == sizeof(hb_ot_var_axis_info_t));
static_assert(alignof(Gfx::FFI::HbOtVarAxisInfo) == alignof(hb_ot_var_axis_info_t));
static_assert(IsSame<decltype(Gfx::FFI::HbOtVarAxisInfo::axis_index), decltype(hb_ot_var_axis_info_t::axis_index)>);
static_assert(IsSame<decltype(Gfx::FFI::HbOtVarAxisInfo::tag), decltype(hb_ot_var_axis_info_t::tag)>);
static_assert(IsSame<decltype(Gfx::FFI::HbOtVarAxisInfo::name_id), decltype(hb_ot_var_axis_info_t::name_id)>);
static_assert(IsSame<decltype(Gfx::FFI::HbOtVarAxisInfo::min_value), decltype(hb_ot_var_axis_info_t::min_value)>);
static_assert(IsSame<decltype(Gfx::FFI::HbOtVarAxisInfo::default_value), decltype(hb_ot_var_axis_info_t::default_value)>);
static_assert(IsSame<decltype(Gfx::FFI::HbOtVarAxisInfo::max_value), decltype(hb_ot_var_axis_info_t::max_value)>);
static_assert(offsetof(Gfx::FFI::HbOtVarAxisInfo, axis_index) == offsetof(hb_ot_var_axis_info_t, axis_index));
static_assert(offsetof(Gfx::FFI::HbOtVarAxisInfo, tag) == offsetof(hb_ot_var_axis_info_t, tag));
static_assert(offsetof(Gfx::FFI::HbOtVarAxisInfo, name_id) == offsetof(hb_ot_var_axis_info_t, name_id));
static_assert(offsetof(Gfx::FFI::HbOtVarAxisInfo, flags) == offsetof(hb_ot_var_axis_info_t, flags));
static_assert(offsetof(Gfx::FFI::HbOtVarAxisInfo, min_value) == offsetof(hb_ot_var_axis_info_t, min_value));
static_assert(offsetof(Gfx::FFI::HbOtVarAxisInfo, default_value) == offsetof(hb_ot_var_axis_info_t, default_value));
static_assert(offsetof(Gfx::FFI::HbOtVarAxisInfo, max_value) == offsetof(hb_ot_var_axis_info_t, max_value));

static_assert(sizeof(Gfx::FFI::HbVariation) == sizeof(hb_variation_t));
static_assert(alignof(Gfx::FFI::HbVariation) == alignof(hb_variation_t));
static_assert(IsSame<decltype(Gfx::FFI::HbVariation::tag), decltype(hb_variation_t::tag)>);
static_assert(IsSame<decltype(Gfx::FFI::HbVariation::value), decltype(hb_variation_t::value)>);
static_assert(offsetof(Gfx::FFI::HbVariation, tag) == offsetof(hb_variation_t, tag));
static_assert(offsetof(Gfx::FFI::HbVariation, value) == offsetof(hb_variation_t, value));

static_assert(sizeof(Gfx::FFI::HbAatLayoutFeatureSelectorInfo) == sizeof(hb_aat_layout_feature_selector_info_t));
static_assert(alignof(Gfx::FFI::HbAatLayoutFeatureSelectorInfo) == alignof(hb_aat_layout_feature_selector_info_t));
static_assert(offsetof(Gfx::FFI::HbAatLayoutFeatureSelectorInfo, name_id) == offsetof(hb_aat_layout_feature_selector_info_t, name_id));
static_assert(offsetof(Gfx::FFI::HbAatLayoutFeatureSelectorInfo, enable) == offsetof(hb_aat_layout_feature_selector_info_t, enable));
static_assert(offsetof(Gfx::FFI::HbAatLayoutFeatureSelectorInfo, disable) == offsetof(hb_aat_layout_feature_selector_info_t, disable));

// The enumerations are as wide as the u32 that the crate passes and returns them as.
static_assert(sizeof(hb_direction_t) == sizeof(u32));
static_assert(sizeof(hb_script_t) == sizeof(u32));
static_assert(sizeof(hb_ot_math_constant_t) == sizeof(u32));
static_assert(sizeof(hb_ot_math_glyph_part_flags_t) == sizeof(u32));
static_assert(sizeof(hb_ot_color_palette_flags_t) == sizeof(u32));
static_assert(sizeof(hb_ot_metrics_tag_t) == sizeof(u32));
static_assert(sizeof(hb_memory_mode_t) == sizeof(u32));
static_assert(sizeof(hb_ot_layout_baseline_tag_t) == sizeof(u32));
static_assert(sizeof(hb_aat_layout_feature_type_t) == sizeof(u32));
static_assert(sizeof(hb_aat_layout_feature_selector_t) == sizeof(u32));
static_assert(sizeof(hb_ot_name_id_t) == sizeof(u32));
static_assert(sizeof(hb_bool_t) == sizeof(int));
static_assert(sizeof(hb_position_t) == sizeof(i32));
static_assert(sizeof(hb_codepoint_t) == sizeof(u32));
static_assert(sizeof(hb_tag_t) == sizeof(u32));
static_assert(Gfx::FFI::DIRECTION_LTR == static_cast<u32>(HB_DIRECTION_LTR));
static_assert(Gfx::FFI::DIRECTION_RTL == static_cast<u32>(HB_DIRECTION_RTL));
static_assert(Gfx::FFI::DIRECTION_BTT == static_cast<u32>(HB_DIRECTION_BTT));
static_assert(Gfx::FFI::SCRIPT_COMMON == static_cast<u32>(HB_SCRIPT_COMMON));
static_assert(Gfx::FFI::SCRIPT_INHERITED == static_cast<u32>(HB_SCRIPT_INHERITED));
static_assert(Gfx::FFI::SCRIPT_LATIN == static_cast<u32>(HB_SCRIPT_LATIN));
static_assert(Gfx::FFI::SCRIPT_ARABIC == static_cast<u32>(HB_SCRIPT_ARABIC));
static_assert(Gfx::FFI::SCRIPT_HANIFI_ROHINGYA == static_cast<u32>(HB_SCRIPT_HANIFI_ROHINGYA));
static_assert(Gfx::FFI::SCRIPT_MANDAIC == static_cast<u32>(HB_SCRIPT_MANDAIC));
static_assert(Gfx::FFI::SCRIPT_MONGOLIAN == static_cast<u32>(HB_SCRIPT_MONGOLIAN));
static_assert(Gfx::FFI::SCRIPT_NKO == static_cast<u32>(HB_SCRIPT_NKO));
static_assert(Gfx::FFI::SCRIPT_PHAGS_PA == static_cast<u32>(HB_SCRIPT_PHAGS_PA));
static_assert(Gfx::FFI::SCRIPT_SYRIAC == static_cast<u32>(HB_SCRIPT_SYRIAC));
static_assert(Gfx::FFI::GLYPH_FLAG_UNSAFE_TO_BREAK == static_cast<u32>(HB_GLYPH_FLAG_UNSAFE_TO_BREAK));
static_assert(Gfx::FFI::GLYPH_FLAG_DEFINED == static_cast<u32>(HB_GLYPH_FLAG_DEFINED));
static_assert(Gfx::FFI::COLOR_PALETTE_USABLE_WITH_LIGHT_BACKGROUND == static_cast<u32>(HB_OT_COLOR_PALETTE_FLAG_USABLE_WITH_LIGHT_BACKGROUND));
static_assert(Gfx::FFI::COLOR_PALETTE_USABLE_WITH_DARK_BACKGROUND == static_cast<u32>(HB_OT_COLOR_PALETTE_FLAG_USABLE_WITH_DARK_BACKGROUND));
static_assert(Gfx::FFI::FEATURE_GLOBAL_END == HB_FEATURE_GLOBAL_END);
static_assert(Gfx::FFI::OT_MATH_CONSTANT_SCRIPT_PERCENT_SCALE_DOWN == static_cast<u32>(HB_OT_MATH_CONSTANT_SCRIPT_PERCENT_SCALE_DOWN));
static_assert(Gfx::FFI::OT_MATH_CONSTANT_SCRIPT_SCRIPT_PERCENT_SCALE_DOWN == static_cast<u32>(HB_OT_MATH_CONSTANT_SCRIPT_SCRIPT_PERCENT_SCALE_DOWN));
static_assert(Gfx::FFI::OT_MATH_CONSTANT_RADICAL_DEGREE_BOTTOM_RAISE_PERCENT == static_cast<u32>(HB_OT_MATH_CONSTANT_RADICAL_DEGREE_BOTTOM_RAISE_PERCENT));
static_assert(Gfx::FFI::OT_MATH_GLYPH_PART_FLAG_EXTENDER == static_cast<u32>(HB_OT_MATH_GLYPH_PART_FLAG_EXTENDER));
static_assert(Gfx::FFI::OT_LAYOUT_BASELINE_TAG_ROMAN == static_cast<u32>(HB_OT_LAYOUT_BASELINE_TAG_ROMAN));
static_assert(Gfx::FFI::AAT_LAYOUT_FEATURE_TYPE_LETTER_CASE == static_cast<u32>(HB_AAT_LAYOUT_FEATURE_TYPE_LETTER_CASE));
static_assert(Gfx::FFI::AAT_LAYOUT_FEATURE_TYPE_LOWER_CASE == static_cast<u32>(HB_AAT_LAYOUT_FEATURE_TYPE_LOWER_CASE));
static_assert(Gfx::FFI::AAT_LAYOUT_FEATURE_TYPE_UPPER_CASE == static_cast<u32>(HB_AAT_LAYOUT_FEATURE_TYPE_UPPER_CASE));
static_assert(Gfx::FFI::AAT_LAYOUT_FEATURE_SELECTOR_SMALL_CAPS == static_cast<u32>(HB_AAT_LAYOUT_FEATURE_SELECTOR_SMALL_CAPS));
static_assert(Gfx::FFI::AAT_LAYOUT_FEATURE_SELECTOR_LOWER_CASE_SMALL_CAPS == static_cast<u32>(HB_AAT_LAYOUT_FEATURE_SELECTOR_LOWER_CASE_SMALL_CAPS));
static_assert(Gfx::FFI::AAT_LAYOUT_FEATURE_SELECTOR_UPPER_CASE_SMALL_CAPS == static_cast<u32>(HB_AAT_LAYOUT_FEATURE_SELECTOR_UPPER_CASE_SMALL_CAPS));
static_assert(Gfx::FFI::OT_METRICS_TAG_CAP_HEIGHT == static_cast<u32>(HB_OT_METRICS_TAG_CAP_HEIGHT));
static_assert(Gfx::FFI::MEMORY_MODE_READONLY == static_cast<u32>(HB_MEMORY_MODE_READONLY));
static_assert(Gfx::FFI::OT_NAME_ID_FONT_FAMILY == static_cast<u32>(HB_OT_NAME_ID_FONT_FAMILY));
static_assert(Gfx::FFI::OT_NAME_ID_FULL_NAME == static_cast<u32>(HB_OT_NAME_ID_FULL_NAME));
static_assert(Gfx::FFI::OT_NAME_ID_POSTSCRIPT_NAME == static_cast<u32>(HB_OT_NAME_ID_POSTSCRIPT_NAME));
static_assert(Gfx::FFI::OT_NAME_ID_TYPOGRAPHIC_FAMILY == static_cast<u32>(HB_OT_NAME_ID_TYPOGRAPHIC_FAMILY));
static_assert(Gfx::FFI::OT_NAME_ID_WWS_FAMILY == static_cast<u32>(HB_OT_NAME_ID_WWS_FAMILY));
static_assert(Gfx::FFI::OT_TAG_VAR_AXIS_ITALIC == static_cast<u32>(HB_OT_TAG_VAR_AXIS_ITALIC));
static_assert(Gfx::FFI::OT_TAG_VAR_AXIS_SLANT == static_cast<u32>(HB_OT_TAG_VAR_AXIS_SLANT));
static_assert(Gfx::FFI::OT_TAG_VAR_AXIS_WEIGHT == static_cast<u32>(HB_OT_TAG_VAR_AXIS_WEIGHT));
static_assert(Gfx::FFI::OT_TAG_VAR_AXIS_WIDTH == static_cast<u32>(HB_OT_TAG_VAR_AXIS_WIDTH));
static_assert(Gfx::FFI::OT_METRICS_TAG_HORIZONTAL_ASCENDER == static_cast<u32>(HB_OT_METRICS_TAG_HORIZONTAL_ASCENDER));
static_assert(Gfx::FFI::OT_METRICS_TAG_HORIZONTAL_DESCENDER == static_cast<u32>(HB_OT_METRICS_TAG_HORIZONTAL_DESCENDER));
static_assert(Gfx::FFI::OT_METRICS_TAG_HORIZONTAL_LINE_GAP == static_cast<u32>(HB_OT_METRICS_TAG_HORIZONTAL_LINE_GAP));
static_assert(Gfx::FFI::OT_METRICS_TAG_X_HEIGHT == static_cast<u32>(HB_OT_METRICS_TAG_X_HEIGHT));
static_assert(Gfx::FFI::OT_METRICS_TAG_UNDERLINE_SIZE == static_cast<u32>(HB_OT_METRICS_TAG_UNDERLINE_SIZE));
