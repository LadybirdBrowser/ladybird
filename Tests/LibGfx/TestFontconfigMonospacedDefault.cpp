/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibTest/TestCase.h>

#include <fontconfig/fontconfig.h>

// Lato, marked as monospaced, is the only font, and no rule names it as an alias of any family.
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
    FcPatternDel(fonts->fonts[0], FC_SPACING);
    VERIFY(FcPatternAddInteger(fonts->fonts[0], FC_SPACING, FC_MONO));
    VERIFY(FcConfigSetCurrent(config));
    Gfx::FontDatabase::install_fonts_of_this_process();
}

TEST_CASE(serif_and_sans_serif_skip_a_monospaced_default_without_an_alias)
{
    EXPECT(!Gfx::FontDatabase::resolve_family("sans-serif"_utf16_fly_string, 400, 0).has_value());
    EXPECT(!Gfx::FontDatabase::resolve_family("serif"_utf16_fly_string, 400, 0).has_value());
}

TEST_CASE(monospace_resolves_to_the_configured_default)
{
    auto family = Gfx::FontDatabase::resolve_family("monospace"_utf16_fly_string, 400, 0);
    EXPECT(family.has_value());
    if (family.has_value())
        EXPECT_EQ(*family, "Lato"_utf16_fly_string);
}
