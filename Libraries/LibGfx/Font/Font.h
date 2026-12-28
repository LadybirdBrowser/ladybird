/*
 * Copyright (c) 2020, Stephan Unverwerth <s.unverwerth@serenityos.org>
 * Copyright (c) 2023, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2023-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/RefPtr.h>
#include <AK/Utf16FlyString.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/RasterizerData.h>

namespace Gfx {

struct FontRasterizerData;

// A pointer to a font is the font of libgfx_rust itself, which counts its references. Only a typeface makes one.
class Font {
    AK_MAKE_NONCOPYABLE(Font);
    AK_MAKE_NONMOVABLE(Font);

public:
    void ref() const;
    void unref() const;

    // The fonts made last stay alive for a while in case they are asked for again. This lets go of those that nothing
    // else holds, and thereby of the data of web fonts that no page uses any more.
    static void release_recent_fonts();

    Font() = delete;
    ~Font() = delete;

    FFI::FontFacts const& facts() const { return *reinterpret_cast<FFI::FontFacts const*>(this); }

    u64 id() const { return facts().id; }
    float point_size() const { return facts().request.point_size; }
    float pixel_size() const { return facts().pixel_size; }
    FFI::FfiFontPixelMetrics const& pixel_metrics() const { return facts().metrics; }
    u8 slope() const { return facts().style.slope; }
    u16 weight() const { return facts().style.weight; }
    u16 width() const { return facts().style.width; }
    Utf16FlyString const& family() const { return typeface().family(); }

    bool is_invisible() const { return facts().request.is_invisible; }

    Typeface const& typeface() const { return *facts().typeface; }

    FontVariationSettings variation_settings() const;
    // How this font is drawn bolder or slanted than its face; weight() and slope() describe the face itself.
    FontSynthesis synthesis() const { return bit_cast<FontSynthesis>(facts().request.synthesis); }
    FontPalette palette() const;

    // What a rasterizer keeps with this font. The first call makes it.
    template<typename Callback>
    FontRasterizerData& rasterizer_data(Callback make) const { return ensure_rasterizer_data<FontRasterizerData>(facts().rasterizer_data, make); }
};

}

template<>
inline constexpr bool AllocatedWithCustomAllocator<Gfx::Font> = true;
