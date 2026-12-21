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

    auto& config = Gfx::GlobalFontConfig::the();
    EXPECT_EQ(config.subpixel_order(), Gfx::FontSubpixelOrder::RGB);
    EXPECT(config.rendering_options_for_font("Example"_utf16_fly_string, 20, 400, 0).allows_lcd_text);
    EXPECT(!config.rendering_options_for_font("Example"_utf16_fly_string, 12, 400, 0).allows_lcd_text);
}
