/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalNavigation.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

class TestFixture {
public:
    explicit TestFixture(StringView name)
        : m_environment(name)
        , m_application(MUST(m_environment.create_application()))
        , m_theme(MUST(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string())))
    {
    }

    NonnullOwnPtr<WebView::HeadlessWebView> create_view() const { return WebView::HeadlessWebView::create(m_theme, { 800, 600 }); }

private:
    Test::HeadlessTestEnvironment m_environment;
    NonnullOwnPtr<Test::HeadlessApplication> m_application;
    Core::AnonymousBuffer m_theme;
};

void spin_until(StringView what, Function<bool()> condition)
{
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return condition() || !deadline->is_active(); });
    if (!condition()) {
        warnln("FAIL: {} did not happen within 30 seconds", what);
        VERIFY_NOT_REACHED();
    }
}

void load_page(WebView::HeadlessWebView& view, URL::URL const& url)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA bool loaded = false;
    view.on_load_finish = [&](URL::URL const& loaded_url) { loaded |= loaded_url == url; };
    view.load_from_browser_ui(url);
    spin_until("the page load"sv, [&] { return loaded; });
    view.on_load_finish = nullptr;
}

Optional<Utf16String> uncommitted_navigation_id(WebView::HeadlessWebView& view)
{
    if (auto navigation = view.traversable().uncommitted_navigation())
        return navigation->navigation_id;
    return {};
}

}

TEST_CASE(a_stop_for_a_navigation_that_another_replaced_leaves_the_other)
{
    TestFixture fixture { "TestNavigationStopLateStop"sv };
    Test::PageServer server { [&](StringView path) { return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = path != "/page"sv }; } };
    auto view = fixture.create_view();
    auto page_url = server.url("127.0.0.1"sv, "/page"sv);
    load_page(*view, page_url);

    auto& page = view->page();
    auto navigable_id = view->traversable().id();
    auto& stub = static_cast<WebContentClientStub&>(page.client());

    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/first"sv));
    spin_until("the first navigation's start"sv, [&] { return uncommitted_navigation_id(*view).has_value(); });
    auto first_navigation_id = uncommitted_navigation_id(*view).release_value();

    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/second"sv));
    spin_until("the second navigation's start"sv, [&] {
        auto navigation_id = uncommitted_navigation_id(*view);
        return navigation_id.has_value() && *navigation_id != first_navigation_id;
    });
    auto second_navigation_id = uncommitted_navigation_id(*view);

    // The page stopped the first navigation before it heard of the second.
    stub.did_stop_navigation(page.id(), navigable_id, first_navigation_id);
    EXPECT_EQ(uncommitted_navigation_id(*view), second_navigation_id);

    // A page that does not host the navigable's active document does not stop its navigation.
    auto other_view = fixture.create_view();
    load_page(*other_view, page_url);
    static_cast<WebContentClientStub&>(other_view->page().client()).did_stop_navigation(other_view->page().id(), navigable_id, *second_navigation_id);
    EXPECT_EQ(uncommitted_navigation_id(*view), second_navigation_id);

    stub.did_stop_navigation(page.id(), navigable_id, *second_navigation_id);
    EXPECT(!uncommitted_navigation_id(*view).has_value());
    EXPECT(!view->is_loading());
    EXPECT_EQ(view->url(), page_url);
}

TEST_CASE(a_stop_while_the_response_is_awaited_ends_the_navigation)
{
    TestFixture fixture { "TestNavigationStopAwaitedResponse"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool requested = false;
    Test::PageServer server { [&](StringView path) {
        requested |= path == "/held"sv;
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = path == "/held"sv };
    } };
    auto view = fixture.create_view();
    auto page_url = server.url("127.0.0.1"sv, "/page"sv);
    load_page(*view, page_url);

    view->run_javascript(MUST(String::formatted("location.href = '{}'", server.url("127.0.0.1"sv, "/held"sv))));
    spin_until("the navigation's request"sv, [&] { return requested; });
    view->run_javascript("window.stop()"_string);
    spin_until("the end of the stopped navigation"sv, [&] { return !uncommitted_navigation_id(*view).has_value(); });

    spin_until("the request's cancellation"sv, [&] { return server.held_requests_were_cancelled(); });
    EXPECT_EQ(view->url(), page_url);
}

namespace {

enum class StopFrom : u8 {
    Script,
    ScriptInTheTaskThatTraverses,
    Toolbar,
};

// Traverses back to an entry whose document is fetched again, and stops while the response is awaited.
void expect_stop_during_a_traversal(StringView name, StopFrom stop_from, bool expect_traversal)
{
    TestFixture fixture { name };
    IGNORE_USE_IN_ESCAPING_LAMBDA size_t first_page_requests = 0;
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold_first_page = false;
    Test::PageServer server { [&](StringView path) {
        if (path == "/first"sv)
            ++first_page_requests;
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = path == "/first"sv && hold_first_page };
    } };
    auto view = fixture.create_view();
    auto first_url = server.url("127.0.0.1"sv, "/first"sv);
    auto second_url = server.url("127.0.0.1"sv, "/second"sv);
    load_page(*view, first_url);
    load_page(*view, second_url);

    hold_first_page = true;
    auto requests_before_traversal = first_page_requests;
    switch (stop_from) {
    case StopFrom::Script:
        view->run_javascript("history.back()"_string);
        spin_until("the traversal's fetch"sv, [&] { return first_page_requests > requests_before_traversal; });
        view->run_javascript("window.stop(); document.title = 'stopped'"_string);
        break;
    case StopFrom::ScriptInTheTaskThatTraverses:
        view->run_javascript("history.back(); window.stop(); document.title = 'stopped'"_string);
        spin_until("the traversal's fetch"sv, [&] { return first_page_requests > requests_before_traversal; });
        break;
    case StopFrom::Toolbar:
        view->traverse_the_history_by_delta(-1);
        spin_until("the traversal's fetch"sv, [&] { return first_page_requests > requests_before_traversal; });
        view->stop_loading();
        break;
    }

    if (!expect_traversal) {
        spin_until("the request's cancellation"sv, [&] { return server.held_requests_were_cancelled(); });
        EXPECT_EQ(view->url(), second_url);
        return;
    }

    // The page reports its stop before the title it sets after it.
    spin_until("the page's stop"sv, [&] { return view->title() == "stopped"_utf16; });
    server.send_held_responses();
    spin_until("the traversal"sv, [&] { return view->url() == first_url; });
}

}

TEST_CASE(a_stop_from_script_leaves_a_traversal_pending)
{
    expect_stop_during_a_traversal("TestNavigationStopScriptTraversal"sv, StopFrom::Script, true);
    expect_stop_during_a_traversal("TestNavigationStopScriptTraversalSameTask"sv, StopFrom::ScriptInTheTaskThatTraverses, true);
}

TEST_CASE(a_stop_from_the_toolbar_abandons_a_traversal)
{
    expect_stop_during_a_traversal("TestNavigationStopToolbarTraversal"sv, StopFrom::Toolbar, false);
}
