/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <AK/Utf16String.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

TEST_CASE(find_in_page_results_end_with_their_document)
{
    Test::HeadlessTestEnvironment environment { "TestFindInPageResults"sv };

    auto app = TRY_OR_FAIL(environment.create_application());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });

    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 1; });

    view->load_html("<!DOCTYPE html><p>marigold seed</p><p>marigold bulb</p><p>marigold pot</p><p id=\"bottom\">crocus</p>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 2; });

    size_t reports = 0;
    Optional<size_t> total_match_count;
    view->on_find_in_page = [&](size_t, Optional<size_t> const& total) {
        ++reports;
        total_match_count = total;
    };

    view->find_in_page("marigold"_utf16);
    Core::EventLoop::current().spin_until([&]() { return reports >= 1; });
    EXPECT(total_match_count == 3u);

    // A same-document navigation keeps the document, and its results with it.
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->run_javascript("location.hash = 'bottom'; document.title = 'at the bottom';"_string);
    Core::EventLoop::current().spin_until([&]() { return title == "at the bottom"sv; });
    EXPECT_EQ(reports, 1u);
    EXPECT(total_match_count == 3u);

    view->load_html("<!DOCTYPE html><p>bluebell pot</p><p>crocus seed</p>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 3; });
    EXPECT_EQ(reports, 2u);
    EXPECT(!total_match_count.has_value());
}
