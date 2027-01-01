/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "StyleTestSupport.h"
#include <LibCore/EventLoop.h>
#include <LibCore/ResourceImplementation.h>
#include <LibCore/ResourceImplementationFile.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibTest/TestCase.h>

TEST_CASE(a_process_without_fonts_has_no_fallback_fonts)
{
    EXPECT_EQ(Gfx::FontDatabase::fallback_typeface_count(), 0u);
}

TEST_CASE(text_is_in_the_bundled_font_without_installed_fonts)
{
    Core::ResourceImplementation::install(make<Core::ResourceImplementationFile>(ByteString::formatted("{}/Base/res", LADYBIRD_SOURCE_DIR)));
    Gfx::FontDatabase::install_fonts_of_this_process("resource://fonts"sv);

    Core::EventLoop event_loop;
    auto document = create_document();
    EXPECT_EQ(family_of_first_font(*document->body()), "SerenitySans"_utf16_fly_string);
}
