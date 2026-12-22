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

// Lato is the only font, and no rule names it as an alias of any family.
TEST_SETUP
{
    auto path = MUST(FileSystem::real_path("test-inputs/fonts/text.ttf"sv));
    auto* config = FcConfigCreate();
    static ScopeGuard cleanup = [config] {
        FcConfigAppFontClear(config);
        FcConfigDestroy(config);
    };
    VERIFY(FcConfigAppFontAddFile(config, reinterpret_cast<FcChar8 const*>(path.characters())));
    VERIFY(FcConfigSetCurrent(config));
    Gfx::FontDatabase::install_fonts_of_this_process();
}

TEST_CASE(generic_family_resolves_to_the_configured_default)
{
    auto family = Gfx::FontDatabase::resolve_family("sans-serif"_utf16_fly_string, 400, 0);
    EXPECT(family.has_value());
    if (family.has_value())
        EXPECT_EQ(*family, "Lato"_utf16_fly_string);
}

TEST_CASE(family_name_without_an_alias_resolves_to_nothing)
{
    EXPECT(!Gfx::FontDatabase::resolve_family("Arial"_utf16_fly_string, 400, 0).has_value());
}
