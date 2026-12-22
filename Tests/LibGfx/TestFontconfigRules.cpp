/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibCore/File.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/GlobalFontConfig.h>
#include <LibTest/TestCase.h>

#include <fontconfig/fontconfig.h>

TEST_SETUP
{
    constexpr auto rules = R"(<fontconfig>
        <dir>/ladybird-test-fonts</dir>
        <match target="pattern">
            <edit name="rgba" mode="assign"><const>bgr</const></edit>
        </match>
        <match target="font">
            <test name="family"><string>Lato</string></test>
            <edit name="hintstyle" mode="assign"><const>hintslight</const></edit>
            <edit name="autohint" mode="assign"><bool>true</bool></edit>
        </match>
        <match target="font">
            <test name="family"><string>Lato</string></test>
            <test target="pattern" name="pixelsize" compare="more"><double>20</double></test>
            <edit name="hinting" mode="assign"><bool>false</bool></edit>
            <edit name="antialias" mode="assign"><bool>false</bool></edit>
        </match>
    </fontconfig>)";
    auto* config = FcConfigCreate();
    static ScopeGuard cleanup = [config] { FcConfigDestroy(config); };
    VERIFY(FcConfigParseAndLoadFromMemory(config, reinterpret_cast<FcChar8 const*>(rules), FcTrue));
    VERIFY(FcConfigSetCurrent(config));
}

static NonnullRefPtr<Gfx::Font> load_font(StringView path)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto bytes = MUST(file->read_until_eof());
    return MUST(Gfx::Typeface::try_load_from_temporary_memory(bytes))->font(12);
}

TEST_CASE(rules_for_a_family_decide_how_its_fonts_are_drawn)
{
    auto options = Gfx::GlobalFontConfig::rendering_options_for_font(load_font("test-inputs/fonts/text.ttf"sv), 1);
    EXPECT(options.hinting_style == Gfx::FFI::FontHintingStyle::Slight);
    EXPECT(options.force_autohinting);
    EXPECT(options.allows_lcd_text);
}

TEST_CASE(rules_match_the_size_that_a_font_is_drawn_at)
{
    auto options = Gfx::GlobalFontConfig::rendering_options_for_font(load_font("test-inputs/fonts/text.ttf"sv), 2);
    EXPECT(options.hinting_style == Gfx::FFI::FontHintingStyle::None);
    EXPECT(!options.allows_lcd_text);
}

TEST_CASE(a_font_without_rules_is_hinted_fully)
{
    auto options = Gfx::GlobalFontConfig::rendering_options_for_font(load_font("test-inputs/fonts/styles.ttc"sv), 1);
    EXPECT(options.hinting_style == Gfx::FFI::FontHintingStyle::Full);
    EXPECT(!options.force_autohinting);
}

TEST_CASE(display_has_the_configured_subpixel_order)
{
    EXPECT(Gfx::GlobalFontConfig::subpixel_order() == Gfx::FFI::FontSubpixelOrder::Bgr);
}

TEST_CASE(font_directories_come_from_the_configuration)
{
    EXPECT_EQ(Gfx::GlobalFontConfig::font_directories(), (Vector<ByteString> { "/ladybird-test-fonts"sv }));
}
