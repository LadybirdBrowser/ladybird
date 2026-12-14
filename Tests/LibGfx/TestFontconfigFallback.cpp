/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibCore/ResourceImplementation.h>
#include <LibCore/ResourceImplementationFile.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/SystemFontMatcher.h>
#include <LibTest/TestCase.h>

#include <fontconfig/fontconfig.h>

TEST_SETUP
{
    auto path = MUST(FileSystem::real_path("test-inputs/fonts/text.ttf"sv));
    auto* config = FcConfigCreate();
    static ScopeGuard cleanup = [config] {
        FcConfigAppFontClear(config);
        FcConfigDestroy(config);
    };
    VERIFY(FcConfigAppFontAddFile(config, reinterpret_cast<FcChar8 const*>(path.characters())));
    auto* fonts = FcConfigGetFonts(config, FcSetApplication);
    VERIFY(fonts && fonts->nfont == 1);

    // The first candidate is no longer available. The next one has exactly the same character coverage.
    auto* missing = FcPatternDuplicate(fonts->fonts[0]);
    FcPatternDel(missing, FC_FILE);
    FcPatternAddString(missing, FC_FILE, reinterpret_cast<FcChar8 const*>("missing-font.ttf"));
    VERIFY(FcFontSetAdd(fonts, missing));
    swap(fonts->fonts[0], fonts->fonts[1]);
    VERIFY(FcConfigAppFontAddFile(config, reinterpret_cast<FcChar8 const*>("test-inputs/fonts/styles.ttc")));
#ifdef TEST_RESOURCE_ROOT
    Core::ResourceImplementation::install(make<Core::ResourceImplementationFile>(MUST(String::from_utf8(TEST_RESOURCE_ROOT ""sv))));
    VERIFY(FcConfigAppFontAddFile(config, reinterpret_cast<FcChar8 const*>("test-inputs/fonts/colrv1-noname.ttf")));
    VERIFY(FcConfigAppFontAddFile(config, reinterpret_cast<FcChar8 const*>("test-inputs/fonts/mono-emoji.ttf")));
#endif

    // Lato covers the requested character on disk, but the configuration excludes its glyphs for bold text.
    constexpr auto rules = R"(<fontconfig>
        <match target="pattern">
            <edit name="family" mode="prepend" binding="strong"><string>Lato</string></edit>
        </match>
        <match target="font">
            <test name="family"><string>Lato</string></test>
            <test target="pattern" name="weight"><const>bold</const></test>
            <edit name="charset" mode="assign"><charset/></edit>
        </match>
        <match target="font">
            <test name="family"><string>Noto Color Faces</string></test>
            <test target="pattern" name="weight"><const>bold</const></test>
            <edit name="charset" mode="assign"><charset/></edit>
        </match>
    </fontconfig>)";
    VERIFY(FcConfigParseAndLoadFromMemory(config, reinterpret_cast<FcChar8 const*>(rules), FcTrue));
    VERIFY(FcConfigSetCurrent(config));
}

TEST_CASE(fallback_skips_an_unloadable_face_with_identical_coverage)
{
    auto path = MUST(FileSystem::real_path("test-inputs/fonts/text.ttf"sv));
    auto match = Gfx::SystemFontMatcher::match_code_point('A', {}, 400, Gfx::FontWidth::Normal, 0, false);
    EXPECT(match.has_value());
    if (match.has_value())
        EXPECT_EQ(match->get<Gfx::SystemFontFile>().path.bytes_as_string_view(), path.view());
}

TEST_CASE(fallback_respects_configured_character_coverage)
{
    auto path = MUST(FileSystem::real_path("test-inputs/fonts/styles.ttc"sv));
    auto match = Gfx::SystemFontMatcher::match_code_point('B', {}, 700, Gfx::FontWidth::Normal, 0, false);
    EXPECT(match.has_value());
    if (match.has_value())
        EXPECT_EQ(match->get<Gfx::SystemFontFile>().path.bytes_as_string_view(), path.view());
}

#ifdef TEST_RESOURCE_ROOT
TEST_CASE(emoji_fallback_prefers_installed_color_glyphs)
{
    auto match = [](u32 code_point, bool emoji) {
        return Gfx::SystemFontMatcher::match_code_point(code_point, {}, 400, Gfx::FontWidth::Normal, 0, emoji);
    };
    for (auto code_point : { 0x1f41eu, 0x1f537u, 0x1f539u }) {
        auto glyph = match(code_point, true);
        EXPECT(glyph.has_value());
        if (glyph.has_value()) {
            auto font = MUST(Gfx::SystemFontMatcher::load(*glyph))->font(12);
            EXPECT(font->is_emoji_font());
            EXPECT(font->horizontal_advance_of_code_point(code_point).has_value());
        }
        EXPECT(!match(code_point, false).has_value());
    }
    EXPECT(!match(0x10ffff, true).has_value());

    auto grin = match(0x1f600, true);
    EXPECT(grin.has_value());
    if (grin.has_value()) {
        auto installed = MUST(FileSystem::real_path("test-inputs/fonts/colrv1-noname.ttf"sv));
        EXPECT_EQ(grin->get<Gfx::SystemFontFile>().path.bytes_as_string_view(), installed.view());
    }
}

TEST_CASE(emoji_fallback_uses_bundled_color_before_an_installed_outline)
{
    auto match = [](bool emoji) {
        return Gfx::SystemFontMatcher::match_code_point(0x1f600, {}, 700, Gfx::FontWidth::Normal, 0, emoji);
    };
    auto text = match(false);
    auto emoji = match(true);
    EXPECT(text.has_value());
    EXPECT(emoji.has_value());
    if (text.has_value() && emoji.has_value()) {
        EXPECT(!MUST(Gfx::SystemFontMatcher::load(*text))->font(12)->is_emoji_font());
        EXPECT(MUST(Gfx::SystemFontMatcher::load(*emoji))->font(12)->is_emoji_font());
    }
}
#endif
