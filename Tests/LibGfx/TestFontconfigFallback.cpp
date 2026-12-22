/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "FallbackFont.h"

#include <AK/ScopeGuard.h>
#include <LibCore/ResourceImplementation.h>
#include <LibCore/ResourceImplementationFile.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/Font/FontService.h>
#include <LibTest/TestCase.h>

#include <fontconfig/fontconfig.h>
#include <initializer_list>
#include <stdlib.h>

TEST_SETUP
{
    VERIFY(setenv("FC_LANG", "en-US", 1) == 0);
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

    auto add_font = [fonts](char const* family, char const* file, int weight, int version, std::initializer_list<char const*> langs, std::initializer_list<u32> coverage, int index = 0, bool scalable = true) {
        auto* charset = FcCharSetCreate();
        for (auto character : coverage)
            VERIFY(FcCharSetAddChar(charset, character));
        auto* languages = FcLangSetCreate();
        for (auto* lang : langs)
            VERIFY(FcLangSetAdd(languages, reinterpret_cast<FcChar8 const*>(lang)));
        auto* font = FcPatternBuild(nullptr,
            FC_FAMILY, FcTypeString, family,
            FC_FILE, FcTypeString, file,
            FC_INDEX, FcTypeInteger, index,
            FC_SCALABLE, FcTypeBool, scalable ? FcTrue : FcFalse,
            FC_WEIGHT, FcTypeInteger, weight,
            FC_FONTVERSION, FcTypeInteger, version,
            FC_LANG, FcTypeLangSet, languages,
            FC_CHARSET, FcTypeCharSet, charset,
            nullptr);
        FcLangSetDestroy(languages);
        FcCharSetDestroy(charset);
        VERIFY(font && FcFontSetAdd(fonts, font));
    };
    add_font("Medium", "test-inputs/fonts/text.ttf", FC_WEIGHT_MEDIUM, 3, { "mn" }, { 0x1825 });
    add_font("Older", "test-inputs/fonts/text.ttf", FC_WEIGHT_REGULAR, 1, { "mn" }, { 0x11660 });
    add_font("Newer", "test-inputs/fonts/styles.ttc", FC_WEIGHT_REGULAR, 2, { "und" }, { 0x1825, 0x11660 });

    add_font("Mongolian Test", "test-inputs/fonts/styles.ttc", FC_WEIGHT_REGULAR, 1, { "mn" }, { 0x1824, 0x1826 });
    add_font("Mongolian Test", "test-inputs/fonts/styles.ttc", FC_WEIGHT_BOLD, 1, { "en", "mn" }, { 0x1824 }, 1);
    add_font("Mongolian Test", "test-inputs/fonts/styles.ttc", FC_WEIGHT_BOLD, 2, { "en", "mn" }, { 0x1826, 0x1827 }, 1, false);

#ifdef TEST_RESOURCE_ROOT
    Core::ResourceImplementation::install(make<Core::ResourceImplementationFile>(MUST(String::from_utf8(TEST_RESOURCE_ROOT ""sv))));
    VERIFY(FcConfigAppFontAddFile(config, reinterpret_cast<FcChar8 const*>("test-inputs/fonts/colrv1-noname.ttf")));
    VERIFY(FcConfigAppFontAddFile(config, reinterpret_cast<FcChar8 const*>("test-inputs/fonts/mono-emoji.ttf")));
#endif

    // Lato covers the requested character on disk, but the configuration excludes its glyphs for bold text.
    constexpr auto rules = R"(<fontconfig>
        <match target="pattern">
            <edit name="family" mode="append" binding="strong"><string>Lato</string></edit>
        </match>
        <match target="pattern">
            <test name="slant"><const>italic</const></test>
            <edit name="family" mode="prepend" binding="strong"><string>Medium</string></edit>
        </match>
        <match target="pattern">
            <test name="weight" compare="more_eq"><const>bold</const></test>
            <edit name="family" mode="prepend" binding="strong"><string>Older</string></edit>
        </match>
        <match target="pattern">
            <test name="weight"><const>medium</const></test>
            <edit name="weight" mode="assign"><const>bold</const></edit>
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

    static auto service = Gfx::FontService::create();
    auto catalog = MUST(service->clone_catalog());
    MUST(Gfx::FontDatabase::install_font_service(MUST(service->connect()), move(catalog.file), catalog.size, catalog.generation));
}

static RefPtr<Gfx::Font const> match_code_point(u32 code_point, u16 weight, u8 slope, bool prefer_color_emoji)
{
    auto presentation = prefer_color_emoji ? Gfx::EmojiPresentation::Emoji : Gfx::EmojiPresentation::Text;
    auto typeface = fallback_typeface(code_point, load_test_font(), weight, slope, presentation);
    if (!typeface)
        return nullptr;
    return typeface->font(12);
}

static bool is_from_file(Gfx::Font const& font, StringView path)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto bytes = MUST(file->read_until_eof());
    return font.typeface().font_data() == bytes.bytes();
}

TEST_CASE(fallback_skips_an_unloadable_face_with_identical_coverage)
{
    auto path = "test-inputs/fonts/text.ttf"sv;
    auto match = match_code_point('A', 400, 0, false);
    EXPECT(match);
    if (match)
        EXPECT(is_from_file(*match, path));
}

TEST_CASE(fallback_prefers_regular_weight_then_the_newer_font)
{
    auto path = "test-inputs/fonts/styles.ttc"sv;
    for (auto code_point : { 0x1825u, 0x11660u }) {
        auto match = match_code_point(code_point, 400, 0, false);
        EXPECT(match);
        if (match)
            EXPECT(is_from_file(*match, path));
    }
}

TEST_CASE(italic_fallback_honors_a_family_rule_for_slant)
{
    auto path = "test-inputs/fonts/text.ttf"sv;
    auto match = match_code_point(0x1825, 400, 1, false);
    EXPECT(match);
    if (match)
        EXPECT(is_from_file(*match, path));
}

TEST_CASE(bold_fallback_honors_a_family_rule_for_weight)
{
    auto path = "test-inputs/fonts/text.ttf"sv;
    auto match = match_code_point(0x11660, 700, 0, false);
    EXPECT(match);
    if (match)
        EXPECT(is_from_file(*match, path));
}

TEST_CASE(bold_fallback_keeps_the_regular_family_when_the_preferred_family_lacks_the_character)
{
    auto path = "test-inputs/fonts/styles.ttc"sv;
    auto match = match_code_point(0x1825, 700, 0, false);
    EXPECT(match);
    if (match)
        EXPECT(is_from_file(*match, path));
}

TEST_CASE(fallback_respects_configured_character_coverage)
{
    auto path = "test-inputs/fonts/styles.ttc"sv;
    auto match = match_code_point('B', 700, 0, false);
    EXPECT(match);
    if (match)
        EXPECT(is_from_file(*match, path));
}

TEST_CASE(bold_fallback_uses_the_bold_face_of_the_selected_family)
{
    auto match = match_code_point('B', 700, 0, false);
    EXPECT(match);
    if (match)
        EXPECT_EQ(match->typeface().collection_index(), 1u);
}

TEST_CASE(bitmap_fallback_only_applies_when_no_scalable_face_covers_the_character)
{
    auto match = [](u32 code_point) {
        return match_code_point(code_point, 700, 0, false);
    };
    auto both = match(0x1826);
    auto bitmap_only = match(0x1827);
    EXPECT(both);
    EXPECT(bitmap_only);
    if (both)
        EXPECT_EQ(both->typeface().collection_index(), 0u);
    if (bitmap_only)
        EXPECT_EQ(bitmap_only->typeface().collection_index(), 1u);
}

TEST_CASE(normal_fallback_prefers_regular_even_when_only_bold_matches_the_locale)
{
    auto match = match_code_point(0x1824, 400, 0, false);
    EXPECT(match);
    if (match)
        EXPECT_EQ(match->typeface().collection_index(), 0u);
}

TEST_CASE(fallback_uses_the_same_substituted_weight_as_family_matching)
{
    auto family = Gfx::FontDatabase::get("Collection Test"_utf16_fly_string, 12, 500, Gfx::FontWidth::Normal, 0);
    auto fallback = match_code_point('B', 500, 0, false);
    EXPECT(family);
    EXPECT(fallback);
    if (family && fallback) {
        EXPECT_EQ(family->typeface().collection_index(), 1u);
        EXPECT_EQ(&family->typeface(), &fallback->typeface());
    }
}

TEST_CASE(italic_fallback_keeps_a_family_without_an_italic_face)
{
    auto path = "test-inputs/fonts/text.ttf"sv;
    auto match = match_code_point('C', 400, 1, false);
    EXPECT(match);
    if (match)
        EXPECT(is_from_file(*match, path));
}

#ifdef TEST_RESOURCE_ROOT
TEST_CASE(emoji_fallback_prefers_installed_color_glyphs)
{
    auto match = [](u32 code_point, bool emoji) {
        return match_code_point(code_point, 400, 0, emoji);
    };
    for (auto code_point : { 0x1f41eu, 0x1f537u, 0x1f539u }) {
        auto glyph = match(code_point, true);
        EXPECT(glyph);
        if (glyph) {
            EXPECT(glyph->is_emoji_font());
            EXPECT(glyph->horizontal_advance_of_code_point(code_point).has_value());
        }
        EXPECT(!match(code_point, false));
    }
    EXPECT(!match(0x10ffff, true));

    auto grin = match(0x1f600, true);
    EXPECT(grin);
    if (grin)
        EXPECT(is_from_file(*grin, "test-inputs/fonts/colrv1-noname.ttf"sv));
}

TEST_CASE(emoji_fallback_uses_bundled_color_before_an_installed_outline)
{
    auto match = [](bool emoji) {
        return match_code_point(0x1f600, 700, 0, emoji);
    };
    auto text = match(false);
    auto emoji = match(true);
    EXPECT(text);
    EXPECT(emoji);
    if (text && emoji) {
        EXPECT(!text->is_emoji_font());
        EXPECT(emoji->is_emoji_font());
    }
}
#endif
