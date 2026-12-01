/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/LexicalPath.h>
#include <AK/Utf16String.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentPage.h>

TEST_CASE(fresh_tab_navigates_remote_frame)
{
    Test::HeadlessTestEnvironment environment { "TestFreshTabNavigatesRemoteFrame"sv };

    auto app = TRY_OR_FAIL(environment.create_application());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = "<!DOCTYPE html>frame"sv }; } };

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });

    size_t loads_finished = 0;
    bool crashed = false;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    view->on_web_content_crashed = [&](auto) { crashed = true; };
    Core::EventLoop::current().spin_until([&] { return loads_finished >= 1; });
    auto& traversable = view->traversable();
    VERIFY(traversable.active_document().is_initial_about_blank());

    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };

    view->run_javascript(MUST(String::formatted(R"js(
        let loads = 0;
        const frame = document.createElement("iframe");
        frame.onload = () => (document.title = `loaded ${{++loads}}`);
        frame.src = "{}";
        document.body.append(frame);
    )js",
        server.url("127.0.0.1"sv, "/first"sv))));
    Core::EventLoop::current().spin_until([&] { return crashed || title == "loaded 1"sv; });
    VERIFY(!crashed);
    VERIFY(traversable.active_document().is_initial_about_blank());
    VERIFY(traversable.children().size() == 1);
    VERIFY(!view->page().hosts_active_document_of(*traversable.children().first()));

    view->run_javascript(MUST(String::formatted(R"js(frame.src = "{}";)js", server.url("127.0.0.1"sv, "/second"sv))));
    Core::EventLoop::current().spin_until([&] { return crashed || title == "loaded 2"sv; });
    VERIFY(!crashed);
}
