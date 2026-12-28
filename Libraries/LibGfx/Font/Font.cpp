/*
 * Copyright (c) 2023, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Font/Font.h>

namespace Gfx {

// NB: A font lends its lists as the types of C++.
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

FontPalette Font::palette() const
{
    return {
        .index = facts().request.palette_index,
        .overrides = Vector<FontPaletteOverride> { span_as<FontPaletteOverride>(facts().request.palette_overrides) },
    };
}

}
