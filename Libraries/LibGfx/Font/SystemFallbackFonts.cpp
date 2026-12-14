/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/Mutex.h>
#include <AK/Singleton.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/Font/SystemFallbackFonts.h>
#include <LibGfx/Font/SystemFontMatcher.h>
#include <LibGfx/RustFFI.h>

namespace Gfx {

namespace {

struct SystemFallbackFontKeyTraits : public DefaultTraits<SystemFallbackFontKey> {
    static unsigned hash(SystemFallbackFontKey const& key)
    {
        auto style = pair_int_hash(pair_int_hash(key.weight, key.width), pair_int_hash(key.slope, key.prefer_color_emoji));
        return pair_int_hash(pair_int_hash(key.code_point, key.base_family.hash()), style);
    }
};

struct SystemFallbackFontCache {
    AK_ALLOC_WITH_KMALLOC;

    Mutex mutex;
    // A miss is an answer too: without it every code point no family covers asks the provider again
    // on every lookup, and for the shared provider that is an IPC round trip.
    // NB: The memo holds typefaces, not fonts, so a font of each size that a page asks for lives only while it is
    //     in use or among the fonts made last, instead of until the font set changes.
    HashMap<SystemFallbackFontKey, RefPtr<Typeface const>, SystemFallbackFontKeyTraits> typefaces;
};

Singleton<SystemFallbackFontCache> s_system_fallback_font_cache;

SystemFallbackFontCache& system_fallback_font_cache()
{
    return *s_system_fallback_font_cache;
}

}

RefPtr<Font const> system_fallback_font(SystemFallbackFontKey const& key, float point_size, ShapeFeatures const& shape_features, FontVariationSettings const& variations, FontSynthesisRequest const& synthesis_request)
{
    auto& cache = system_fallback_font_cache();
    // NB: The lookup runs under the lock rather than beside it, so one code point is matched once
    //     even when several threads want it. The cost falls on misses only.
    MutexLocker locker(cache.mutex);
    auto const& typeface = cache.typefaces.ensure(key, [&]() -> RefPtr<Typeface const> {
        auto font = FontDatabase::the().get_font_for_code_point(
            key.code_point, key.base_family, point_size, key.weight, key.width, key.slope, key.prefer_color_emoji);
        if (!font)
            return nullptr;
        return &font->typeface();
    });
    if (!typeface)
        return nullptr;
    return typeface->font(point_size, variations, shape_features, typeface->synthesis_for(synthesis_request, variations));
}

void clear_system_fallback_font_cache()
{
    auto& cache = system_fallback_font_cache();
    MutexLocker locker(cache.mutex);
    cache.typefaces.clear();
}

size_t system_fallback_font_cache_size()
{
    auto& cache = system_fallback_font_cache();
    MutexLocker locker(cache.mutex);
    return cache.typefaces.size();
}

}

extern "C" {
void const* ladybird_gfx_system_fallback_font(u32, void const*, u16, u16, u8, bool, float, Gfx::FFI::FfiShapeFeature const*, size_t, Gfx::FFI::FfiVariationAxis const*, size_t, Gfx::FFI::FfiFallbackSynthesis);
void const* ladybird_gfx_font_invisible_variant(void const*);
}

// Transfers one reference to the caller, or answers null where no installed font covers the code point. The fallback
// fonts of the base font's family are searched first, where the platform keeps fallback fonts per family.
extern "C" void const* ladybird_gfx_system_fallback_font(u32 code_point, void const* base_font, u16 weight, u16 width, u8 slope, bool prefer_color_emoji, float point_size, Gfx::FFI::FfiShapeFeature const* features, size_t feature_count, Gfx::FFI::FfiVariationAxis const* axes, size_t axis_count, Gfx::FFI::FfiFallbackSynthesis synthesis)
{
    Gfx::ShapeFeatures shape_features;
    shape_features.append(reinterpret_cast<Gfx::ShapeFeature const*>(features), feature_count);
    Gfx::FontVariationSettings variations;
    for (size_t i = 0; i < axis_count; ++i)
        variations.axes.set(Gfx::FourCC::from_u32(axes[i].tag), axes[i].value);
    String base_family;
    if (base_font && Gfx::SystemFontMatcher::code_point_match_depends_on_base_family())
        base_family = MUST(static_cast<Gfx::Font const*>(base_font)->typeface().family().view().to_utf8());
    auto font = Gfx::system_fallback_font(
        {
            .code_point = code_point,
            .base_family = move(base_family),
            .weight = weight,
            .width = width,
            .slope = slope,
            .prefer_color_emoji = prefer_color_emoji,
        },
        point_size, shape_features, variations, {
                                                    .weight = weight,
                                                    .slope = slope,
                                                    .oblique_angle = synthesis.oblique_angle,
                                                    .allows_weight = synthesis.allows_weight,
                                                    .allows_style = synthesis.allows_style,
                                                    .allows_small_caps = synthesis.allows_small_caps,
                                                });
    return font ? font.leak_ref() : nullptr;
}

// https://drafts.csswg.org/css-fonts-4/#invisible-fallback
// An anonymous face with the selected face's metrics and no ink. Transfers one reference to the caller, which owns the
// variant and memoizes it for as long as it needs it.
extern "C" void const* ladybird_gfx_font_invisible_variant(void const* font)
{
    VERIFY(font);
    return &static_cast<Gfx::Font const*>(font)->invisible_variant().leak_ref();
}
