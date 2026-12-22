/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "FallbackFont.h"

#include <AK/ScopeGuard.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibTest/TestCase.h>
#include <dlfcn.h>
#include <fontconfig/fontconfig.h>
#include <initializer_list>

static int sort_count;

extern "C" FcFontSet* FcFontSort(FcConfig* config, FcPattern* pattern, FcBool trim, FcCharSet** charset, FcResult* result)
{
    static auto sort = reinterpret_cast<decltype(&FcFontSort)>(dlsym(RTLD_NEXT, "FcFontSort"));
    VERIFY(sort);
    ++sort_count;
    return sort(config, pattern, trim, charset, result);
}

TEST_CASE(fallback_sorts_once_per_emoji_preference_without_style_rules)
{
    auto* config = FcConfigCreate();
    ScopeGuard cleanup = [config] {
        FcConfigAppFontClear(config);
        FcConfigDestroy(config);
    };
    VERIFY(FcConfigAppFontAddFile(config, reinterpret_cast<FcChar8 const*>("test-inputs/fonts/text.ttf")));
    VERIFY(FcConfigAppFontAddFile(config, reinterpret_cast<FcChar8 const*>("test-inputs/fonts/colrv1-noname.ttf")));
    VERIFY(FcConfigSetCurrent(config));
    Gfx::FontDatabase::install_fonts_of_this_process();
    auto base_font = load_test_font();

    for (bool emoji : { false, true }) {
        auto before = sort_count;
        for (auto weight : { 100, 200, 300, 400, 450, 500, 600, 650, 700, 800, 900 }) {
            for (auto slope : { 0, 1, 2 }) {
                auto presentation = emoji ? Gfx::EmojiPresentation::Emoji : Gfx::EmojiPresentation::Text;
                EXPECT(fallback_typeface(emoji ? 0x1f600 : 'A', base_font, weight, slope, presentation));
            }
        }
        EXPECT_EQ(sort_count - before, 1);
    }
}
