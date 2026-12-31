/*
 * Copyright (c) 2020-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Utf16FlyString.h>
#include <LibGfx/ScalingMode.h>
#include <LibWeb/CSS/Display.h>
#include <LibWeb/CSS/Enums.h>
#include <LibWeb/CSS/InstalledStyle.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/PseudoElement.h>
#include <LibWeb/CSS/StyleRecordID.h>
#include <LibWeb/CSS/StyleValues/CursorStyleValue.h>
#include <LibWeb/CSS/StyleValues/RustStyleValueHandle.h>
#include <LibWeb/ComputedValuesRustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/StyleEngineRustFFI.h>
#include <LibWebCommon/CSS/PreferredColorScheme.h>

namespace Web::CSS {

// FIXME: Find a better place for this helper.
inline Gfx::ScalingMode to_gfx_scaling_mode(ImageRendering css_value, Gfx::IntSize source, Gfx::IntSize target)
{
    switch (css_value) {
    case ImageRendering::Auto:
    case ImageRendering::HighQuality:
    case ImageRendering::Optimizequality:
    case ImageRendering::Smooth:
        if (target.width() < source.width() && target.height() < source.height())
            return Gfx::ScalingMode::BilinearMipmap;
        return Gfx::ScalingMode::Bilinear;
    case ImageRendering::CrispEdges:
    case ImageRendering::Optimizespeed:
    case ImageRendering::Pixelated:
        return Gfx::ScalingMode::NearestNeighbor;
    }
    VERIFY_NOT_REACHED();
}

// The inherited longhands a style holds as bits beside its inherited groups, each read at its
// field's shift and width.
inline u8 inherited_bits_field(ComputedValuesFFI::InheritedBits bits, u32 shift, u32 width)
{
    return static_cast<u8>((bits >> shift) & ((1u << width) - 1));
}

inline Visibility visibility_from_inherited_bits(ComputedValuesFFI::InheritedBits bits)
{
    return static_cast<Visibility>(inherited_bits_field(bits, ComputedValuesFFI::INHERITED_BITS_VISIBILITY_SHIFT, ComputedValuesFFI::INHERITED_BITS_VISIBILITY_WIDTH));
}

// The properties that do not inherit a style holds as bits in its root, each read at its field's
// shift and width.
inline u8 reset_bits_field(ComputedValuesFFI::ResetBits bits, u32 shift, u32 width)
{
    return static_cast<u8>((bits >> shift) & ((1u << width) - 1));
}

inline Overflow overflow_x_from_reset_bits(ComputedValuesFFI::ResetBits bits) { return static_cast<Overflow>(reset_bits_field(bits, ComputedValuesFFI::RESET_BITS_OVERFLOW_X_SHIFT, ComputedValuesFFI::RESET_BITS_OVERFLOW_X_WIDTH)); }

// The style groups that C++ reads, each with its place among the groups of a style.
struct ComputedValues {
    struct InheritedUIValues : ComputedValuesFFI::InheritedUIValues {
        static constexpr size_t style_group_index = ComputedValuesFFI::STYLE_GROUP_INDEX_INHERITED_UI;

        ReadonlySpan<ComputedValuesFFI::ComputedCursor> cursor_span() const { return { cursor.pointer, cursor.length }; }
        static RefPtr<CursorStyleValue const> cursor_style_value(ComputedValuesFFI::ComputedCursor const& value)
        {
            if (!value.is_cursor_value)
                return nullptr;
            return adopt_ref(*new CursorStyleValue(RustStyleValueHandle::retained(static_cast<StyleValueFFI::StyleValueData const*>(value.cursor.pointer))));
        }
        PreferredColorScheme color_scheme_value() const { return static_cast<PreferredColorScheme>(color_scheme); }
    };

    struct InheritedTextValues : ComputedValuesFFI::InheritedTextValues {
        static constexpr size_t style_group_index = ComputedValuesFFI::STYLE_GROUP_INDEX_INHERITED_TEXT;

        Color color_value() const { return Color::from_bgra(color); }
    };

    struct FontValues : ComputedValuesFFI::FontValues {
        static constexpr size_t style_group_index = ComputedValuesFFI::STYLE_GROUP_INDEX_FONT;

        // https://drafts.csswg.org/css-fonts/#first-available-font
        ComputedValuesFFI::FfiFontOfStyle first_available_font() const { return ComputedValuesFFI::rust_font_group_first_available_font(this); }
    };

    struct MiscInteractionValues : ComputedValuesFFI::MiscInteractionValues {
        static constexpr size_t style_group_index = ComputedValuesFFI::STYLE_GROUP_INDEX_MISC_INTERACTION;

        ScrollSnapStrictness scroll_snap_strictness_value() const { return static_cast<ScrollSnapStrictness>(scroll_snap_strictness); }
    };

    struct EffectsValues : ComputedValuesFFI::EffectsValues {
        static constexpr size_t style_group_index = ComputedValuesFFI::STYLE_GROUP_INDEX_EFFECTS;
    };

    struct SizingValues : ComputedValuesFFI::SizingValues {
        static constexpr size_t style_group_index = ComputedValuesFFI::STYLE_GROUP_INDEX_SIZING;
    };

    struct BoxValues : ComputedValuesFFI::BoxValues {
        static constexpr size_t style_group_index = ComputedValuesFFI::STYLE_GROUP_INDEX_BOX;
    };
};

// NB: The box group is the last one.
inline constexpr size_t style_root_group_count = ComputedValuesFFI::STYLE_GROUP_INDEX_BOX + 1 - ComputedValuesFFI::STYLE_GROUP_ROOT_START;

// Reads one group of the style whose groups `record` points at: a style record's, or a style layout
// made of its own. This is the only place C++ knows how a style finds a group: the groups from
// ROOT_START on are in the style's root, and a pointer to each of its group sets follows them.
template<size_t index>
void const* style_record_group_payload(ComputedValuesFFI::StyleRecordGroups const* record)
{
    VERIFY(record);
    auto const* slots = reinterpret_cast<void const* const*>(record);
    if constexpr (index >= ComputedValuesFFI::STYLE_GROUP_ROOT_START)
        return slots[index - ComputedValuesFFI::STYLE_GROUP_ROOT_START];
    else if constexpr (index >= ComputedValuesFFI::STYLE_GROUP_VISUAL_SET_START)
        return static_cast<void const* const*>(slots[style_root_group_count + 2])[index - ComputedValuesFFI::STYLE_GROUP_VISUAL_SET_START];
    else if constexpr (index >= ComputedValuesFFI::STYLE_GROUP_RARE_SET_START)
        return static_cast<void const* const*>(slots[style_root_group_count + 1])[index - ComputedValuesFFI::STYLE_GROUP_RARE_SET_START];
    else
        return static_cast<void const* const*>(slots[style_root_group_count])[index];
}

// Reads what the inherited set of the style whose groups `record` points at holds beside its
// groups, which follow them in the set.
inline ComputedValuesFFI::InheritedSetValues const& style_record_inherited_values(ComputedValuesFFI::StyleRecordGroups const* record)
{
    VERIFY(record);
    auto const* slots = reinterpret_cast<void const* const*>(record);
    auto const* inherited_set = static_cast<void const* const*>(slots[style_root_group_count]);
    return *reinterpret_cast<ComputedValuesFFI::InheritedSetValues const*>(inherited_set + ComputedValuesFFI::STYLE_GROUP_RARE_SET_START);
}

// Reads the reset bits of the style whose groups `record` points at, which follow its set pointers.
inline ComputedValuesFFI::ResetBits style_record_reset_bits(ComputedValuesFFI::StyleRecordGroups const* record)
{
    VERIFY(record);
    auto const* slots = reinterpret_cast<void const* const*>(record);
    return *reinterpret_cast<ComputedValuesFFI::ResetBits const*>(slots + style_root_group_count + 3);
}

template<typename StyleGroup>
StyleGroup const& style_record_group(ComputedValuesFFI::StyleRecordGroups const* record)
{
    auto const* payload = style_record_group_payload<StyleGroup::style_group_index>(record);
    VERIFY(payload);
    return *static_cast<StyleGroup const*>(payload);
}

}
