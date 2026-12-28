/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/Math.h>
#include <AK/NeverDestroyed.h>
#include <AK/ScopeGuard.h>
#include <AK/TypeCasts.h>
#include <Compositor/FontSkia.h>
#include <LibCompositing/PainterTypesRustFFI.h>
#include <LibGfx/RasterizerData.h>
#include <LibGfx/RustFFI.h>

#include <core/SkData.h>
#include <core/SkFont.h>
#include <core/SkFontArguments.h>
#include <core/SkFontMgr.h>
#include <core/SkFontTypes.h>
#include <core/SkStream.h>
#include <core/SkSurfaceProps.h>
#include <core/SkTypeface.h>
#include <ports/SkFontMgr_empty.h>

#if defined(USE_FONTCONFIG)
#    include <LibGfx/Font/GlobalFontConfig.h>
#endif

#ifdef AK_OS_MACOS
#    include <CoreText/CoreText.h>
#    include <ports/SkTypeface_mac.h>
#    include <src/ports/SkTypeface_mac_ct.h>
#endif

#ifdef AK_OS_WINDOWS
#    include <AK/Windows.h>
#    include <src/ports/SkTypeface_win_dw.h>
#endif

using Compositor::FontRasterizer;
using Gfx::FFI::FontFacts;
using Gfx::FFI::TypefaceFacts;

static FontRasterizer s_font_rasterizer { FontRasterizer::Platform };
static bool s_use_test_font_rendering { false };

#ifdef AK_OS_WINDOWS
struct WindowsTextSettings {
    SkFont::Edging edging { SkFont::Edging::kAntiAlias };
    SkPixelGeometry pixel_geometry { kUnknown_SkPixelGeometry };
    // The contrast that other engines use on Windows, unless the ClearType Text Tuner saved one. The gamma is that of sRGB.
    float contrast { 1.0f };
    float gamma { SK_GAMMA_EXPONENT };
};
static WindowsTextSettings s_windows_text_settings;
#endif

#if defined(USE_FONTCONFIG)
static SkFontHinting to_skia_hinting(Gfx::FFI::FontHintingStyle style)
{
    switch (style) {
    case Gfx::FFI::FontHintingStyle::None:
        return SkFontHinting::kNone;
    case Gfx::FFI::FontHintingStyle::Slight:
        return SkFontHinting::kSlight;
    case Gfx::FFI::FontHintingStyle::Normal:
        return SkFontHinting::kNormal;
    case Gfx::FFI::FontHintingStyle::Full:
        return SkFontHinting::kFull;
    }
    VERIFY_NOT_REACHED();
}

// The scale's bits sit above, bit 0 says the word holds an answer, bits 1 and 2 carry the style and bit 3 the
// autohinting flag, and bit 4 records whether the font allows LCD text.
static constexpr u64 rendering_options_memo_holds_answer = 1;

static u64 encode_rendering_options(float scale, Gfx::FFI::FontRenderingOptions options)
{
    return (static_cast<u64>(bit_cast<u32>(scale)) << 32)
        | rendering_options_memo_holds_answer
        | (static_cast<u64>(to_underlying(options.hinting_style)) << 1)
        | (static_cast<u64>(options.force_autohinting) << 3)
        | (static_cast<u64>(options.allows_lcd_text) << 4);
}
#endif

namespace {

// What the compositor keeps with each typeface.
struct TypefaceRasterizerData final : public Gfx::RasterizerData {
    explicit TypefaceRasterizerData(sk_sp<SkTypeface> typeface)
        : typeface(move(typeface))
    {
    }

    sk_sp<SkTypeface> typeface;
};

// The Skia typeface of font data from the font manager of the platform. Null where FreeType is that font manager.
// The typeface loaders are called directly, because a font manager also finds the system fonts when it is made.
sk_sp<SkTypeface> make_platform_skia_typeface([[maybe_unused]] sk_sp<SkData> const& data, [[maybe_unused]] TypefaceFacts const& typeface)
{
    if (s_font_rasterizer == FontRasterizer::FreeType)
        return nullptr;
#if defined(AK_OS_MACOS)
    if (auto const* font = static_cast<CTFontRef>(Gfx::FFI::typeface_rust_create_core_text_font(&typeface))) {
        ScopeGuard release_font = [&] { CFRelease(font); };
        return SkMakeTypefaceFromCTFont(font);
    }
    // The CoreText typeface loader of Skia loads only the first face of font data.
    if (typeface.ttc_index != 0)
        return nullptr;
    return SkTypeface_Mac::MakeFromStream(std::make_unique<SkMemoryStream>(data), SkFontArguments {});
#elif defined(AK_OS_WINDOWS)
    return DWriteFontTypeface::MakeFromStream(std::make_unique<SkMemoryStream>(data), SkFontArguments {}.setCollectionIndex(static_cast<int>(typeface.ttc_index)));
#else
    return nullptr;
#endif
}

// The font data of a typeface, for Skia. Null for a typeface without font data.
sk_sp<SkData> skia_font_data(TypefaceFacts const& typeface)
{
    auto const* owner = typeface.font_data_owner;
    if (!owner)
        return nullptr;

    // Skia can keep a typeface in text blobs and glyph caches after the typeface is gone, so it gets a reference of its
    // own to the font data.
    Gfx::FFI::font_data_rust_ref(owner);
    auto bytes = typeface.font_data;
    return SkData::MakeWithProc(
        bytes.data(), bytes.size(), [](void const*, void* font_data) { Gfx::FFI::font_data_rust_unref(font_data); }, const_cast<void*>(owner));
}

SkFontMgr& freetype_font_manager()
{
    static NeverDestroyed<sk_sp<SkFontMgr>> font_manager { SkFontMgr_New_Custom_Empty() };
    return **font_manager;
}

sk_sp<SkTypeface> make_skia_typeface(TypefaceFacts const& typeface)
{
#ifdef AK_OS_MACOS
    if (auto const* core_text_font = static_cast<CTFontRef>(typeface.core_text_font))
        return SkMakeTypefaceFromCTFont(core_text_font);
#endif
    auto data = skia_font_data(typeface);
    if (!data)
        return nullptr;
    if (auto skia_typeface = make_platform_skia_typeface(data, typeface))
        return skia_typeface;

    // FreeType also loads some data that the font manager of the platform does not.
    if (auto skia_typeface = freetype_font_manager().makeFromStream(std::make_unique<SkMemoryStream>(data), SkFontArguments {}.setCollectionIndex(static_cast<int>(typeface.ttc_index))))
        return skia_typeface;

    dbgln("Compositor: Skia does not load the typeface of family '{}'", typeface.family);
    return nullptr;
}

// The Skia typeface of a typeface. Null if Skia cannot load it.
sk_sp<SkTypeface> const& skia_typeface(TypefaceFacts const& typeface)
{
    return Gfx::ensure_rasterizer_data<TypefaceRasterizerData>(typeface.rasterizer_data, [&] { return make<TypefaceRasterizerData>(make_skia_typeface(typeface)); }).typeface;
}

// The typeface of the font's variations and palette. Without either, or if Skia cannot apply them, it is the typeface
// itself.
sk_sp<SkTypeface> typeface_with_variations(FontFacts const& font)
{
    auto const& typeface = skia_typeface(*font.typeface);
    if (!typeface)
        return nullptr;
    auto const& request = font.request;
    auto has_default_palette = request.palette_index == 0 && request.palette_overrides.is_empty();
    if (request.variations.is_empty() && has_default_palette)
        return typeface;

    Vector<SkFontArguments::VariationPosition::Coordinate> coordinates;
    coordinates.ensure_capacity(request.variations.size());
    for (auto const& [tag, value] : request.variations)
        coordinates.unchecked_append({ SkSetFourByteTag(tag[0], tag[1], tag[2], tag[3]), value });
    Vector<SkFontArguments::Palette::Override> palette_overrides;
    palette_overrides.ensure_capacity(request.palette_overrides.size());
    for (auto const& [index, color] : request.palette_overrides)
        palette_overrides.unchecked_append({ index, color });
    SkFontArguments arguments;
    arguments.setVariationDesignPosition({ coordinates.data(), static_cast<int>(coordinates.size()) });
    arguments.setPalette({ request.palette_index, palette_overrides.data(), static_cast<int>(palette_overrides.size()) });
    arguments.setCollectionIndex(static_cast<int>(font.typeface->ttc_index));
#ifdef AK_OS_MACOS
    // NB: The CoreText typefaces of Skia ignore the palette of their arguments, so FreeType draws a font with another
    //     palette, where the typeface has font data that it can load.
    if (!has_default_palette) {
        if (auto data = skia_font_data(*font.typeface)) {
            if (auto freetype_typeface = freetype_font_manager().makeFromStream(std::make_unique<SkMemoryStream>(data), arguments))
                return freetype_typeface;
        }
    }
#endif
    if (auto clone = typeface->makeClone(arguments))
        return clone;
    return typeface;
}

// What the compositor keeps with each font.
struct FontRasterizerData final : public Gfx::RasterizerData {
    explicit FontRasterizerData(FontFacts const& font)
        : typeface(typeface_with_variations(font))
    {
    }

    sk_sp<SkTypeface> typeface;
#if defined(USE_FONTCONFIG)
    // A font is drawn at one scale most of the time, and fontconfig's answer is a pure function of the family, the
    // scaled pixel size, the weight and the slope, so one answer is kept.
    Atomic<u64> rendering_options_memo { 0 };
#endif
};

FontRasterizerData& font_data(FontFacts const& font)
{
    return Gfx::ensure_rasterizer_data<FontRasterizerData>(font.rasterizer_data, [&] { return make<FontRasterizerData>(font); });
}

#if defined(USE_FONTCONFIG)
Gfx::FFI::FontRenderingOptions rendering_options(FontFacts const& font, float scale, FontRasterizerData& data)
{
    auto& memo = data.rendering_options_memo;
    auto value = memo.load(AK::MemoryOrder::memory_order_relaxed);
    if ((value & rendering_options_memo_holds_answer) != 0 && bit_cast<float>(static_cast<u32>(value >> 32)) == scale) {
        return Gfx::FFI::FontRenderingOptions {
            .hinting_style = static_cast<Gfx::FFI::FontHintingStyle>((value >> 1) & 3),
            .force_autohinting = ((value >> 3) & 1) != 0,
            .allows_lcd_text = ((value >> 4) & 1) != 0,
        };
    }

    auto options = Gfx::GlobalFontConfig::rendering_options_for_font(font, scale);
    memo.store(encode_rendering_options(scale, options), AK::MemoryOrder::memory_order_relaxed);
    return options;
}
#endif

}

namespace Compositor {

void set_font_rasterizer(FontRasterizer rasterizer)
{
    s_font_rasterizer = rasterizer;
}

void use_test_font_rendering()
{
    s_use_test_font_rendering = true;
}

#ifdef AK_OS_WINDOWS
// What the ClearType Text Tuner saved for the first display. Empty if it never ran.
static Optional<DWORD> clear_type_tuner_value(wchar_t const* name)
{
    DWORD value = 0;
    DWORD size = sizeof(value);
    if (RegGetValueW(HKEY_CURRENT_USER, L"Software\\Microsoft\\Avalon.Graphics\\DISPLAY1", name, RRF_RT_REG_DWORD, nullptr, &value, &size) != ERROR_SUCCESS)
        return {};
    return value;
}

void load_windows_text_settings()
{
    auto& settings = s_windows_text_settings;

    BOOL smooths_fonts = TRUE;
    if (SystemParametersInfoW(SPI_GETFONTSMOOTHING, 0, &smooths_fonts, 0) && !smooths_fonts) {
        settings.edging = SkFont::Edging::kAlias;
        return;
    }

    UINT smoothing_type = 0;
    if (SystemParametersInfoW(SPI_GETFONTSMOOTHINGTYPE, 0, &smoothing_type, 0) && smoothing_type == FE_FONTSMOOTHINGCLEARTYPE) {
        UINT orientation = FE_FONTSMOOTHINGORIENTATIONRGB;
        SystemParametersInfoW(SPI_GETFONTSMOOTHINGORIENTATION, 0, &orientation, 0);
        settings.edging = SkFont::Edging::kSubpixelAntiAlias;
        settings.pixel_geometry = orientation == FE_FONTSMOOTHINGORIENTATIONBGR ? kBGR_H_SkPixelGeometry : kRGB_H_SkPixelGeometry;
    }

    // The contrast is a percentage, and the gamma is in thousandths.
    if (auto contrast = clear_type_tuner_value(L"EnhancedContrastLevel"); contrast.has_value())
        settings.contrast = clamp(static_cast<float>(*contrast) / 100.0f, SkSurfaceProps::kMinContrastInclusive, SkSurfaceProps::kMaxContrastInclusive);
    if (auto gamma = clear_type_tuner_value(L"GammaLevel"); gamma.has_value())
        settings.gamma = clamp(static_cast<float>(*gamma) / 1000.0f, 1.0f, 2.2f);
}
#endif

#if defined(AK_OS_LINUX) && defined(USE_FONTCONFIG)
static SkPixelGeometry configured_pixel_geometry()
{
    switch (Gfx::GlobalFontConfig::subpixel_order()) {
    case Gfx::FFI::FontSubpixelOrder::None:
        return kUnknown_SkPixelGeometry;
    case Gfx::FFI::FontSubpixelOrder::Rgb:
        return kRGB_H_SkPixelGeometry;
    case Gfx::FFI::FontSubpixelOrder::Bgr:
        return kBGR_H_SkPixelGeometry;
    case Gfx::FFI::FontSubpixelOrder::VerticalRgb:
        return kRGB_V_SkPixelGeometry;
    case Gfx::FFI::FontSubpixelOrder::VerticalBgr:
        return kBGR_V_SkPixelGeometry;
    }
    VERIFY_NOT_REACHED();
}
#endif

SkSurfaceProps skia_text_surface_properties(u32 flags, [[maybe_unused]] bool allows_lcd_text)
{
    auto geometry = kUnknown_SkPixelGeometry;
#if defined(AK_OS_LINUX) && defined(USE_FONTCONFIG)
    if (allows_lcd_text && !s_use_test_font_rendering) {
        static auto const configured_geometry = configured_pixel_geometry();
        geometry = configured_geometry;
    }
#endif
#if defined(AK_OS_LINUX)
    // Skia's default sRGB text gamma makes partially covered pixels too bright on dark backgrounds.
    // Use Chromium's Linux text contrast and gamma.
    if (!s_use_test_font_rendering)
        return { flags, geometry, 0.2f, 1.2f };
#endif
#if defined(AK_OS_WINDOWS)
    if (!s_use_test_font_rendering) {
        if (allows_lcd_text)
            geometry = s_windows_text_settings.pixel_geometry;
        return { flags, geometry, s_windows_text_settings.contrast, s_windows_text_settings.gamma };
    }
#endif
    return { flags, geometry };
}

Optional<SkFont> skia_font(FontFacts const& font, float scale, [[maybe_unused]] bool requests_lcd_text)
{
    auto& data = font_data(font);
    if (!data.typeface)
        return {};

    SkFont sk_font { data.typeface, font.pixel_size * scale };
    sk_font.setSubpixel(true);

    // NB: Skia's x axis runs as text does but its y axis runs downward, so a slant that tips the glyphs' tops toward
    //     the end of the line is a negative skew.
    auto const& synthesis = font.request.synthesis;
    sk_font.setEmbolden(synthesis.bold);
    if (synthesis.oblique_angle != 0)
        sk_font.setSkewX(-AK::tan(AK::to_radians(synthesis.oblique_angle)));

#if defined(USE_FONTCONFIG)
    if (s_use_test_font_rendering) {
        sk_font.setHinting(SkFontHinting::kNormal);
    } else {
        auto options = rendering_options(font, scale, data);
        sk_font.setHinting(to_skia_hinting(options.hinting_style));
        sk_font.setForceAutoHinting(options.force_autohinting);
        if (requests_lcd_text && options.allows_lcd_text)
            sk_font.setEdging(SkFont::Edging::kSubpixelAntiAlias);
    }
#endif

#ifdef AK_OS_WINDOWS
    if (!s_use_test_font_rendering) {
        auto edging = s_windows_text_settings.edging;
        if (edging != SkFont::Edging::kSubpixelAntiAlias || requests_lcd_text)
            sk_font.setEdging(edging);
    }
#endif

    return sk_font;
}

void apply_font_smoothing([[maybe_unused]] SkFont& sk_font, [[maybe_unused]] Compositing::FontSmoothing font_smoothing)
{
#ifdef AK_OS_MACOS
    // INTEROP: Blink disables CoreGraphics outline dilation for antialiased text.
    // https://source.chromium.org/chromium/chromium/src/+/main:third_party/blink/renderer/platform/fonts/mac/font_platform_data_mac.mm
    switch (font_smoothing) {
    case Compositing::FontSmoothing::Antialiased:
        sk_font.setEdging(SkFont::Edging::kAntiAlias);
        sk_font.setHinting(SkFontHinting::kNone);
        break;
    case Compositing::FontSmoothing::None:
        sk_font.setEdging(SkFont::Edging::kAlias);
        break;
    case Compositing::FontSmoothing::SubpixelAntialiased:
        sk_font.setEdging(SkFont::Edging::kSubpixelAntiAlias);
        break;
    default:
        break;
    }
#endif
}

}
