/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Environment.h>
#include <LibCore/File.h>
#include <LibGfx/Font/GlobalFontConfig.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>

TEST_CASE(desktop_rules_apply_to_the_display_and_the_selected_font)
{
    Test::TemporaryDirectory directory { "TestFontconfigRendering"sv };
    auto path = directory.path().append("fonts.conf"sv).string();
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write));
    MUST(file->write_until_depleted(R"(
        <fontconfig>
            <match target="font">
                <test name="desktop" compare="contains"><string>KDE</string></test>
                <edit name="rgba" mode="assign"><const>rgb</const></edit>
            </match>
            <match target="font">
                <test name="pixelsize" compare="less"><double>18</double></test>
                <edit name="rgba" mode="assign"><const>none</const></edit>
            </match>
        </fontconfig>
    )"sv));
    file->close();
    MUST(Core::Environment::set("FONTCONFIG_FILE"sv, path, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("XDG_CURRENT_DESKTOP"sv, "KDE:Plasma"sv, Core::Environment::Overwrite::Yes));

    EXPECT(Gfx::GlobalFontConfig::subpixel_order() == Gfx::FFI::FontSubpixelOrder::Rgb);
    auto font_file = MUST(Core::File::open("test-inputs/fonts/text.ttf"sv, Core::File::OpenMode::Read));
    auto font_data = MUST(font_file->read_until_eof());
    auto font = MUST(Gfx::Typeface::try_load_from_temporary_memory(font_data))->font(12);
    EXPECT_EQ(font->pixel_size(), 16);
    EXPECT(Gfx::GlobalFontConfig::rendering_options_for_font(font, 1.25f).allows_lcd_text);
    EXPECT(!Gfx::GlobalFontConfig::rendering_options_for_font(font, 0.75f).allows_lcd_text);
}
