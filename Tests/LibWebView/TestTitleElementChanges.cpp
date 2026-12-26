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
#include <LibWebCommon/WebView/PageTitle.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

// The view shows the document's title after a title element is replaced or removed, not the title from before.
TEST_CASE(title_element_replacement_and_removal)
{
    Test::HeadlessTestEnvironment environment { "TestTitleElementChanges"sv };

    auto app = TRY_OR_FAIL(environment.create_application());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });

    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 1; });

    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };

    view->load_html(R"html(<!DOCTYPE html><title>TITLE_A</title>)html"sv);
    Core::EventLoop::current().spin_until([&]() { return title == "TITLE_A"sv; });

    view->run_javascript(R"js(
        const replacement = document.createElement("title");
        replacement.textContent = "TITLE_B";
        document.querySelector("title").replaceWith(replacement);
    )js"_string);
    Core::EventLoop::current().spin_until([&]() { return title == "TITLE_B"sv; });

    // A document without a title element has an empty title, which the view shows as the page's URL.
    view->run_javascript(R"js(document.querySelector("title").remove();)js"_string);
    auto url = Utf16String::from_utf8(view->url().serialize());
    Core::EventLoop::current().spin_until([&]() { return title == url; });

    view->run_javascript(R"js(
        const title = document.createElement("title");
        title.textContent = "TITLE_C";
        document.head.append(title);
    )js"_string);
    Core::EventLoop::current().spin_until([&]() { return title == "TITLE_C"sv; });
}

static NonnullOwnPtr<WebView::HeadlessWebView> create_loaded_view()
{
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto view = WebView::HeadlessWebView::create(MUST(Gfx::load_system_theme(theme_path.string())), { 800, 600 });

    bool loaded = false;
    view->on_load_finish = [&](auto const&) { loaded = true; };
    Core::EventLoop::current().spin_until([&] { return loaded; });
    view->on_load_finish = nullptr;
    return view;
}

TEST_CASE(a_long_title_is_cut)
{
    Test::HeadlessTestEnvironment environment { "TestLongTitle"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = create_loaded_view();

    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };

    // The page still gets all of its title.
    view->run_javascript(R"js(
        document.title = "a".repeat(5000);
        if (document.title.length !== 5000)
            document.title = "cut";
    )js"_string);
    Core::EventLoop::current().spin_until([&] { return title.length_in_code_units() == WebView::MAX_PAGE_TITLE_LENGTH; });

    // The cut never splits a surrogate pair.
    view->run_javascript(R"js(document.title = "b" + "\u{1f600}".repeat(5000);)js"_string);
    Core::EventLoop::current().spin_until([&] { return title.length_in_code_units() == WebView::MAX_PAGE_TITLE_LENGTH - 1; });

    EXPECT(view->page().client().is_open());
    view->on_title_change = nullptr;
}

TEST_CASE(a_renderer_that_reports_a_title_past_the_limit_misbehaves)
{
    Test::HeadlessTestEnvironment environment { "TestTitlePastTheLimit"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = create_loaded_view();
    NonnullRefPtr client = view->page().client();

    auto report_title = [&](size_t length) {
        auto title = Utf16String::from_utf8(MUST(String::repeated('a', length)));
        static_cast<WebContentClientStub&>(*client).did_change_title(view->page().id(), move(title));
    };
    report_title(WebView::MAX_PAGE_TITLE_LENGTH);
    EXPECT(client->is_open());
    report_title(WebView::MAX_PAGE_TITLE_LENGTH + 1);
    EXPECT(!client->is_open());
}
