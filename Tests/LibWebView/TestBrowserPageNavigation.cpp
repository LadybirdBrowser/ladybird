/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/LexicalPath.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/InternalURLs.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

namespace {

NonnullOwnPtr<WebView::HeadlessWebView> create_view()
{
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    return WebView::HeadlessWebView::create(MUST(Gfx::load_system_theme(theme_path.string())), { 800, 600 });
}

// Returns whether the condition held before the timeout.
bool spin_until(Function<bool()> condition, AK::Duration timeout = AK::Duration::from_seconds(10))
{
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(timeout, [&] { timed_out = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return timed_out || condition(); });
    return condition();
}

class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    using Test::HeadlessApplication::HeadlessApplication;

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions& request_server_options, WebView::WebContentOptions& web_content_options) override
    {
        Test::HeadlessApplication::create_platform_options(browser_options, request_server_options, web_content_options);
        browser_options.allow_popups = WebView::AllowPopups::Yes;
    }

    virtual Optional<WebView::ViewImplementation&> open_blank_new_tab(Web::HTML::ActivateTab, WebView::ViewImplementation const*, MayBePrivate) const override
    {
        opened_tabs.append(create_view());
        return *opened_tabs.last();
    }

    mutable Vector<NonnullOwnPtr<WebView::HeadlessWebView>> opened_tabs;
};

bool any_view_shows(Function<bool(URL::URL const&)> const& matches)
{
    bool found = false;
    WebView::ViewImplementation::for_each_view([&](WebView::ViewImplementation& view) {
        view.traversable().for_each_in_inclusive_subtree([&](WebView::CanonicalNavigable const& navigable) {
            found |= matches(navigable.active_document_url());
            return found ? IterationDecision::Break : IterationDecision::Continue;
        });
        return found ? IterationDecision::Break : IterationDecision::Continue;
    });
    return found;
}

bool any_view_shows_a_browser_page()
{
    return any_view_shows(URL::is_webui_url);
}

void load(WebView::ViewImplementation& view, URL::URL const& url)
{
    view.load_from_browser_ui(url);
    EXPECT(spin_until([&] { return view.url() == url && view.title() == "ready"sv; }));
}

}

TEST_CASE(web_page_cannot_open_a_browser_page)
{
    Test::HeadlessTestEnvironment environment { "TestBrowserPageNavigation"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    ByteString redirect_headers;
    Test::PageServer server { [&](StringView path) -> Test::PageResponse {
        if (path.starts_with("/redirect?"sv)) {
            redirect_headers = ByteString::formatted("Location: {}\r\n", path.substring_view("/redirect?"sv.length()));
            return { .status = "302 Found"sv, .headers = redirect_headers };
        }
        return { .body = "<!DOCTYPE html><title>ready</title><body>"sv };
    } };
    auto view = create_view();
    size_t pages_loaded = 0;

    for (auto script : {
             "location.href = 'TARGET'"sv,
             "location.replace('TARGET#fragment')"sv,
             "location.href = '/redirect?TARGET'"sv,
             "document.body.innerHTML = '<a href=TARGET>'; document.querySelector('a').click()"sv,
             "document.body.innerHTML = '<a href=TARGET target=_blank>'; document.querySelector('a').click()"sv,
             "document.body.innerHTML = '<form action=TARGET>'; document.querySelector('form').submit()"sv,
             "document.head.innerHTML += '<meta http-equiv=refresh content=\"0;url=TARGET\">'"sv,
             "document.body.innerHTML = '<iframe src=TARGET>'"sv,
             "document.body.innerHTML = '<iframe name=frame>'; open('TARGET', 'frame')"sv,
             "document.body.innerHTML = '<iframe>'; frames[0].location = 'TARGET'"sv,
             "document.body.innerHTML = '<iframe srcdoc=\"<script>top.location = `TARGET`</script>\">'"sv,
             "open('TARGET')"sv,
         }) {
        auto run_with_target = [&](StringView target) {
            load(*view, server.url("127.0.0.1"sv, ByteString::formatted("/?{}", ++pages_loaded)));
            view->run_javascript(MUST(String::from_byte_string(script.replace("TARGET"sv, target, ReplaceMode::All))));
        };

        // The script does navigate to a page of the site, so only the target keeps it from opening one of the browser's.
        auto allowed_path = ByteString::formatted("/allowed/{}", pages_loaded);
        run_with_target(server.url("127.0.0.1"sv, allowed_path).serialize().to_byte_string());
        if (!spin_until([&] { return any_view_shows([&](auto const& url) { return url.serialize_path() == allowed_path.view(); }); }))
            FAIL(ByteString::formatted("Did not navigate: {}", script));

        run_with_target("about:version"sv);
        if (spin_until(any_view_shows_a_browser_page, AK::Duration::from_milliseconds(700)))
            FAIL(ByteString::formatted("Opened a page of the browser: {}", script));
    }
}

TEST_CASE(browser_page_opens_another)
{
    Test::HeadlessTestEnvironment environment { "TestBrowserPageNavigation"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto view = create_view();

    view->load_from_browser_ui(URL::about_version());
    EXPECT(spin_until([&] { return view->url() == URL::about_version() && !view->title().is_empty(); }));
    view->run_javascript("location.href = 'about:licenses'"_string);
    EXPECT(spin_until([&] { return view->url() == URL::about_licenses(); }));
}

TEST_CASE(html_loaded_as_a_string_cannot_open_a_browser_page)
{
    Test::HeadlessTestEnvironment environment { "TestBrowserPageNavigation"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto view = create_view();

    view->load_html("<!DOCTYPE html><title>ready</title><a href=about:version>"sv);
    EXPECT(spin_until([&] { return view->title() == "ready"sv && !view->is_loading(); }));
    view->run_javascript("document.querySelector('a').click()"_string);
    EXPECT(!spin_until(any_view_shows_a_browser_page, AK::Duration::from_milliseconds(700)));
}

TEST_CASE(restored_tab_keeps_which_page_opens_a_browser_page)
{
    Test::HeadlessTestEnvironment environment { "TestBrowserPageNavigation"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    Test::PageServer server { [](StringView) -> Test::PageResponse { return { .body = "<!DOCTYPE html><title>ready</title><a href=about:version>"sv }; } };

    WebView::SessionHistorySnapshot snapshot;
    {
        auto original = create_view();
        load(*original, server.url("127.0.0.1"sv, "/"sv));
        original->load_from_browser_ui(URL::about_crashes());
        EXPECT(spin_until([&] { return original->title() == "Crash Reports"sv && !original->is_loading(); }));
        snapshot = original->session_history_snapshot();
    }

    auto restored = create_view();
    TRY_OR_FAIL(restored->restore_session_history_from_snapshot(move(snapshot)));
    EXPECT(spin_until([&] { return restored->title() == "Crash Reports"sv && !restored->is_loading(); }));

    restored->traverse_the_history_by_delta(-1);
    EXPECT(spin_until([&] { return restored->title() == "ready"sv && !restored->is_loading(); }));
    restored->run_javascript("document.querySelector('a').click()"_string);
    EXPECT(!spin_until(any_view_shows_a_browser_page, AK::Duration::from_milliseconds(700)));

    restored->traverse_the_history_by_delta(1);
    EXPECT(spin_until([&] { return restored->title() == "Crash Reports"sv && !restored->is_loading(); }));
    restored->run_javascript("document.getElementById('settings').click()"_string);
    EXPECT(spin_until([&] { return restored->url().serialize() == "about:settings#feedback"sv; }));
}

TEST_CASE(source_of_a_page_cannot_open_a_browser_page)
{
    Test::HeadlessTestEnvironment environment { "TestBrowserPageNavigation"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    Test::PageServer server { [](StringView) -> Test::PageResponse { return { .body = "<!DOCTYPE html><title>ready</title><a href=about:version>"sv }; } };
    auto view = create_view();

    load(*view, server.url("127.0.0.1"sv, "/"sv));
    view->get_source();
    EXPECT(spin_until([&] { return !app->opened_tabs.is_empty() && app->opened_tabs.first()->url() == URL::about_srcdoc(); }));
    auto& source_tab = *app->opened_tabs.first();
    source_tab.run_javascript("location.href = 'about:version'"_string);
    EXPECT(!spin_until(any_view_shows_a_browser_page, AK::Duration::from_milliseconds(700)));
}
