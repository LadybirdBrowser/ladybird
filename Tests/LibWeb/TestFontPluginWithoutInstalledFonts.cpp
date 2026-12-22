/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/ResourceImplementation.h>
#include <LibCore/ResourceImplementationFile.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibTest/TestCase.h>
#include <LibWeb/Platform/FontPlugin.h>

TEST_CASE(a_process_without_fonts_has_no_fallback_fonts)
{
    EXPECT_EQ(Gfx::FontDatabase::fallback_typeface_count(), 0u);
}

TEST_CASE(default_font_is_the_bundled_font_without_installed_fonts)
{
    Core::ResourceImplementation::install(make<Core::ResourceImplementationFile>(MUST(String::formatted("{}/Base/res", LADYBIRD_SOURCE_DIR))));
    Gfx::FontDatabase::install_fonts_of_this_process("resource://fonts"sv);
    Web::Platform::FontPlugin font_plugin(false);

    auto font = font_plugin.default_font(12);
    VERIFY(font);
    EXPECT_EQ(font->family(), "SerenitySans"_utf16_fly_string);
}
