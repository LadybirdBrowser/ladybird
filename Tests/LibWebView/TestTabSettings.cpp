/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibTest/TestCase.h>
#include <LibWebView/Settings.h>

TEST_CASE(extension_side_panel_width_survives_a_tab_settings_change)
{
    auto settings = WebView::Settings::create_from_json(MUST(JsonValue::from_string(R"({"tabs":{"extensionSidePanelWidth":417}})"sv)));
    auto tabs = settings.tab_settings();
    tabs.vertical_tabs_expanded_width = 236;
    settings.set_tab_settings(tabs);

    auto saved = settings.serialize_json();
    auto const& saved_tabs = saved.as_object().get_object("tabs"sv).value();
    EXPECT_EQ(saved_tabs.get_integer<u16>("extensionSidePanelWidth"sv).value_or(0), 417);
    EXPECT_EQ(saved_tabs.get_integer<u16>("verticalTabsExpandedWidth"sv).value_or(0), 236);
}
