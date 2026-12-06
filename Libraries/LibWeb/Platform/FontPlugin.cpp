/*
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/String.h>
#include <AK/TypeCasts.h>
#include <LibCore/Resource.h>
#include <LibCore/StandardPaths.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/Font/PathFontProvider.h>
#include <LibGfx/Font/Typeface.h>
#include <LibWeb/Platform/FontPlugin.h>

namespace Web::Platform {

static FontPlugin* s_the;

FontPlugin& FontPlugin::the()
{
    VERIFY(s_the);
    return *s_the;
}

void FontPlugin::install(FontPlugin& plugin)
{
    VERIFY(!s_the);
    s_the = &plugin;
}

FontPlugin::FontPlugin(bool is_layout_test_mode, Gfx::SystemFontProvider* font_provider)
    : m_is_layout_test_mode(is_layout_test_mode)
{
    if (!font_provider)
        font_provider = &static_cast<Gfx::PathFontProvider&>(Gfx::FontDatabase::the().install_system_font_provider(make<Gfx::PathFontProvider>()));
    if (is<Gfx::PathFontProvider>(*font_provider)) {
        auto& path_font_provider = static_cast<Gfx::PathFontProvider&>(*font_provider);
        // Load anything we can find in the system's font directories
        for (auto const& path : Gfx::FontDatabase::font_directories().release_value_but_fixme_should_propagate_errors())
            path_font_provider.load_all_fonts_from_uri(MUST(String::formatted("file://{}", path)));
    }

    update_generic_fonts();

    if (is_layout_test_mode)
        m_symbol_font_names = { "Noto Emoji"_utf16_fly_string };
}

FontPlugin::~FontPlugin() = default;

RefPtr<Gfx::Font> FontPlugin::default_font(float point_size, Optional<Gfx::FontVariationSettings> const& font_variation_settings, Optional<Gfx::ShapeFeatures> const& shape_features)
{
    auto font_name = generic_font_name(GenericFont::UiSansSerif);
    if (auto font = Gfx::FontDatabase::the().get(font_name, point_size, 400, Gfx::FontWidth::Normal, 0, font_variation_settings, shape_features))
        return font;
    // NB: On a system with no fonts installed, text is drawn in the font that comes with Ladybird.
    return Gfx::FontDatabase::the().get("SerenitySans"_utf16_fly_string, point_size, 400, Gfx::FontWidth::Normal, 0, font_variation_settings, shape_features);
}

Vector<Utf16FlyString> FontPlugin::symbol_font_names()
{
    return m_symbol_font_names;
}

void FontPlugin::set_system_font_family(Utf16FlyString system_font_family)
{
    MutexLocker locker(m_generic_font_cache_mutex);
    if (m_system_font_family == system_font_family)
        return;
    m_system_font_family = move(system_font_family);
    m_generic_font_cache.clear();
}

void FontPlugin::update_generic_fonts()
{
    // Store fallback font lists for each generic font category.
    // The actual font selection happens in generic_font_name() based on availability.

    m_generic_font_fallbacks.resize(to_underlying(GenericFont::__Count));

    // Fallback fonts to look for if Gfx::Font can't load expected font.
    // The lists are basically arbitrary, taken from https://www.w3.org/Style/Examples/007/fonts.en.html
    // (We also add Android-specific font names to the list from W3 where required.)
    Vector<Utf16FlyString> cursive_fallbacks { "Comic Sans MS"_utf16_fly_string, "Comic Sans"_utf16_fly_string, "Apple Chancery"_utf16_fly_string, "Bradley Hand"_utf16_fly_string, "Brush Script MT"_utf16_fly_string, "Snell Roundhand"_utf16_fly_string, "URW Chancery L"_utf16_fly_string, "Dancing Script"_utf16_fly_string };
    Vector<Utf16FlyString> fantasy_fallbacks { "Impact"_utf16_fly_string, "Luminari"_utf16_fly_string, "Chalkduster"_utf16_fly_string, "Jazz LET"_utf16_fly_string, "Blippo"_utf16_fly_string, "Stencil Std"_utf16_fly_string, "Marker Felt"_utf16_fly_string, "Trattatello"_utf16_fly_string, "Coming Soon"_utf16_fly_string };
    // NB: Fonts with an OpenType MATH table: the one macOS users most often have first, then the ones TeX and Linux
    //     distributions ship, then the one Windows ships. STIXGeneral, which macOS ships, has no MATH table, but was
    //     made for mathematical text.
    Vector<Utf16FlyString> math_fallbacks { "STIX Two Math"_utf16_fly_string, "Latin Modern Math"_utf16_fly_string, "XITS Math"_utf16_fly_string, "Libertinus Math"_utf16_fly_string, "TeX Gyre Termes Math"_utf16_fly_string, "DejaVu Math TeX Gyre"_utf16_fly_string, "Cambria Math"_utf16_fly_string, "STIXGeneral"_utf16_fly_string };
    Vector<Utf16FlyString> monospace_fallbacks { "Andale Mono"_utf16_fly_string, "Courier New"_utf16_fly_string, "Courier"_utf16_fly_string, "FreeMono"_utf16_fly_string, "OCR A Std"_utf16_fly_string, "Noto Sans Mono"_utf16_fly_string, "DejaVu Sans Mono"_utf16_fly_string, "Droid Sans Mono"_utf16_fly_string, "Liberation Mono"_utf16_fly_string };
    Vector<Utf16FlyString> sans_serif_fallbacks { "Arial"_utf16_fly_string, "Helvetica"_utf16_fly_string, "Verdana"_utf16_fly_string, "Trebuchet MS"_utf16_fly_string, "Gill Sans"_utf16_fly_string, "Noto Sans"_utf16_fly_string, "Avantgarde"_utf16_fly_string, "Optima"_utf16_fly_string, "Arial Narrow"_utf16_fly_string, "Liberation Sans"_utf16_fly_string, "Roboto"_utf16_fly_string };
    Vector<Utf16FlyString> serif_fallbacks { "Times"_utf16_fly_string, "Times New Roman"_utf16_fly_string, "Didot"_utf16_fly_string, "Georgia"_utf16_fly_string, "Palatino"_utf16_fly_string, "Bookman"_utf16_fly_string, "New Century Schoolbook"_utf16_fly_string, "American Typewriter"_utf16_fly_string, "Liberation Serif"_utf16_fly_string, "Roman"_utf16_fly_string, "Noto Serif"_utf16_fly_string };

    auto fallback_set = [&](GenericFont font) -> Vector<Utf16FlyString>& {
        return m_generic_font_fallbacks[to_underlying(font)];
    };

    fallback_set(GenericFont::Cursive) = move(cursive_fallbacks);
    fallback_set(GenericFont::Fantasy) = move(fantasy_fallbacks);
    fallback_set(GenericFont::Math) = move(math_fallbacks);
    fallback_set(GenericFont::Monospace) = move(monospace_fallbacks);
    fallback_set(GenericFont::SansSerif) = move(sans_serif_fallbacks);
    fallback_set(GenericFont::Serif) = move(serif_fallbacks);
    fallback_set(GenericFont::UiMonospace) = fallback_set(GenericFont::Monospace);
    fallback_set(GenericFont::UiRounded) = fallback_set(GenericFont::SansSerif);
    fallback_set(GenericFont::UiSansSerif) = fallback_set(GenericFont::SansSerif);
    fallback_set(GenericFont::UiSerif) = fallback_set(GenericFont::Serif);
}

Utf16FlyString FontPlugin::generic_font_name(GenericFont generic_font)
{
    if (m_is_layout_test_mode)
        return "SerenitySans"_utf16_fly_string;

    MutexLocker locker(m_generic_font_cache_mutex);
    return m_generic_font_cache.ensure(generic_font, [&] {
        return compute_generic_font_name(generic_font);
    });
}

Utf16FlyString FontPlugin::compute_generic_font_name(GenericFont generic_font)
{
    // https://drafts.csswg.org/css-fonts-4/#generic-font-families
    // User agents should provide reasonable default choices for the generic font families, that express the
    // characteristics of each family as well as possible, within the limits allowed by the underlying technology.
    // NB: Choose a family in fallback order, independently of weight and slope. Font matching selects a face
    //     within that family, so different styles do not switch to unrelated families.

    auto const& fallbacks = m_generic_font_fallbacks[to_underlying(generic_font)];

    StringView generic_family_name;
    switch (generic_font) {
    case GenericFont::Cursive:
        generic_family_name = "cursive"sv;
        break;
    case GenericFont::Fantasy:
        generic_family_name = "fantasy"sv;
        break;
    case GenericFont::Math:
        generic_family_name = "math"sv;
        break;
    case GenericFont::Monospace:
    case GenericFont::UiMonospace:
        generic_family_name = "monospace"sv;
        break;
    case GenericFont::SansSerif:
    case GenericFont::UiRounded:
    case GenericFont::UiSansSerif:
        generic_family_name = "sans-serif"sv;
        break;
    case GenericFont::Serif:
    case GenericFont::UiSerif:
        generic_family_name = "serif"sv;
        break;
    default:
        VERIFY_NOT_REACHED();
    }

    if (generic_font == GenericFont::UiSansSerif && m_system_font_family.has_value()) {
        auto system_font_family_is_available = false;
        Gfx::FontDatabase::the().for_each_typeface_with_family_name(m_system_font_family.value(), [&](Gfx::Typeface const&) {
            system_font_family_is_available = true;
        });
        if (system_font_family_is_available)
            return m_system_font_family.value();
    }

    auto name = Gfx::FontDatabase::the().resolve_family(generic_family_name, 400, 0);
    if (name.has_value()) {
        if (Gfx::FontDatabase::the().get(name.value(), 16, 400, Gfx::FontWidth::Normal, 0))
            return name.release_value();
    }

    for (auto const& family : fallbacks) {
        bool is_available = false;
        Gfx::FontDatabase::the().for_each_typeface_with_family_name(family, [&](Gfx::Typeface const&) {
            is_available = true;
        });
        if (is_available)
            return family;
    }

    // NB: Without a math font, math text is drawn in the serif font, rather than in the family listed after math.
    if (generic_font == GenericFont::Math)
        return compute_generic_font_name(GenericFont::Serif);

    return fallbacks.first();
}

}
