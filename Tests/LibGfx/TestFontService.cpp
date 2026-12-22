/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "FallbackFont.h"

#include <AK/Array.h>
#include <LibCore/EventLoop.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/Font/FontService.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>

// This process gets its installed fonts from a font service that it runs itself.
TEST_SETUP
{
    Array directories { MUST(String::from_byte_string(MUST(FileSystem::real_path("test-inputs/fonts"sv)))) };
    static auto service = Gfx::FontService::create(directories);
    auto catalog = MUST(service->clone_catalog());
    MUST(Gfx::FontDatabase::install_font_service(MUST(service->connect()), move(catalog.file), catalog.size, catalog.generation));
}

static void run_on_another_thread(Function<void()> function)
{
    auto thread = Threading::Thread::construct("FontQuestion"sv, [function = move(function)] {
        function();
        return 0;
    });
    thread->start();
    (void)thread->join();
}

// The document thread is inside a join, pumping nothing, while the pass it waits for needs a code point no family in its
// cascade covers. The answer has to come from a connection the document thread does not own, or this never returns.
TEST_CASE(a_question_from_another_thread_is_answered_while_the_main_thread_is_blocked)
{
    // The document thread's loop exists and is not running, exactly as it will be during a join.
    Core::EventLoop event_loop;

    auto cascade = make_fallback_cascade(load_test_font(), 400);
    IGNORE_USE_IN_ESCAPING_LAMBDA RefPtr<Gfx::Font const> fallback;
    IGNORE_USE_IN_ESCAPING_LAMBDA RefPtr<Gfx::Font> cold_family;
    IGNORE_USE_IN_ESCAPING_LAMBDA RefPtr<Gfx::Typeface> local_font;
    run_on_another_thread([&] {
        fallback = fallback_font(cascade, 'A');
        // A catalog face carries a face id and no font data, so the first use of any system family has to ask the font
        // service to open the file, from whichever thread uses it first.
        cold_family = Gfx::FontDatabase::get("Collection Test"_utf16_fly_string, 12, 700, Gfx::FontWidth::Normal, 0);
        // A @font-face src: local() is not only the main thread's work either: a worker's thread asks it too.
        local_font = Gfx::FontDatabase::get_typeface_by_local_name("Lato-Bold"_utf16_fly_string);
    });
    EXPECT(fallback);
    EXPECT(cold_family);
    EXPECT(local_font);
}

#ifdef AK_OS_MACOS
TEST_CASE(core_text_fonts_are_available_by_family_and_local_name)
{
    if (!Gfx::FontDatabase::has_typeface_with_family_name("PingFang SC"_utf16_fly_string))
        return;
    EXPECT(Gfx::FontDatabase::get("PingFang SC"_utf16_fly_string, 12, 400, Gfx::FontWidth::Normal, 0));
    EXPECT(Gfx::FontDatabase::get_typeface_by_local_name("PingFangSC-Regular"_utf16_fly_string));
    EXPECT(!Gfx::FontDatabase::get_typeface_by_local_name("PingFangSC-Nonexistent"_utf16_fly_string));
}

TEST_CASE(code_point_fallback_searches_the_fallback_fonts_of_the_base_family)
{
    // Menlo has no U+2024 ONE DOT LEADER, and its fallback fonts give one as wide as its own glyphs.
    auto base_font = Gfx::FontDatabase::get("Menlo"_utf16_fly_string, 10.5f, 400, Gfx::FontWidth::Normal, 0);
    EXPECT(base_font);
    if (!base_font)
        return;
    auto fallback = fallback_font(make_fallback_cascade(*base_font, 400, 0, 10.5f), 0x2024);
    EXPECT(fallback);
    if (!fallback)
        return;
    EXPECT_APPROXIMATE_WITH_ERROR(fallback->horizontal_advance_of_code_point(0x2024).value_or(0), base_font->horizontal_advance_of_code_point('A').value_or(0), 0.1f);
}

TEST_CASE(code_point_fallback_finds_a_glyph_for_historic_site)
{
    auto base_font = Gfx::FontDatabase::get("Arial"_utf16_fly_string, 24, 400, Gfx::FontWidth::Normal, 0);
    EXPECT(base_font);
    if (!base_font)
        return;
    auto fallback = fallback_font(make_fallback_cascade(*base_font, 400, 0, 24), 0x26ec);
    EXPECT(fallback);
    if (fallback)
        EXPECT(fallback->horizontal_advance_of_code_point(0x26ec).has_value());
}

TEST_CASE(code_point_fallback_in_text_presentation_avoids_the_color_emoji_font)
{
    // U+267F WHEELCHAIR SYMBOL defaults to emoji presentation, and a monochrome font has it too.
    auto cascade = make_fallback_cascade(load_test_font(), 400);
    auto color_font = fallback_font(cascade, 0x267F, Gfx::EmojiPresentation::Emoji);
    auto text_font = fallback_font(cascade, 0x267F);
    EXPECT(color_font);
    EXPECT(text_font);
    if (!color_font || !text_font)
        return;
    EXPECT_EQ(color_font->family(), "Apple Color Emoji"_utf16_fly_string);
    EXPECT_NE(text_font->family(), "Apple Color Emoji"_utf16_fly_string);
}
#endif
