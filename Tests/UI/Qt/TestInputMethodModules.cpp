/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/InputMethodModules.h>

TEST_CASE(fcitx_fallbacks_preserve_the_requested_plugin)
{
    auto fcitx = Ladybird::input_method_fallbacks("fcitx", false, false);
    EXPECT(fcitx.modules == "wayland;fcitx;ibus");
    EXPECT(fcitx.set_ibus_use_portal);

    auto fcitx5 = Ladybird::input_method_fallbacks("fcitx5", false, false);
    EXPECT(fcitx5.modules == "wayland;fcitx5;ibus");
    EXPECT(fcitx5.set_ibus_use_portal);
}

TEST_CASE(respect_explicit_portal_setting)
{
    auto fallbacks = Ladybird::input_method_fallbacks("fcitx", false, true);
    EXPECT(fallbacks.modules == "wayland;fcitx;ibus");
    EXPECT(!fallbacks.set_ibus_use_portal);
}

TEST_CASE(respect_explicit_module_lists_and_other_input_methods)
{
    auto expect_no_changes = [](QByteArray const& module, bool modules_set) {
        auto fallbacks = Ladybird::input_method_fallbacks(module, modules_set, false);
        EXPECT(fallbacks.modules.isEmpty());
        EXPECT(!fallbacks.set_ibus_use_portal);
    };
    expect_no_changes("fcitx", true);
    expect_no_changes("fcitx5", true);
    expect_no_changes("ibus", false);
    expect_no_changes("fcitx4", false);
    expect_no_changes("", false);
    expect_no_changes({}, false);
}
