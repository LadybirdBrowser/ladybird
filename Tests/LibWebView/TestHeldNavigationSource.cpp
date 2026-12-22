/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/HTML/VisibilityState.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebView/Application.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <signal.h>

namespace {

// Holds each navigation opened in a background tab, with its source, as a browser UI that loads such tabs later does.
class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    Optional<Web::HTML::PreparedNavigationDescriptor>& held_navigation() const { return m_held_navigation; }

private:
    virtual void open_navigation_in_new_tab(Web::HTML::PreparedNavigationDescriptor navigation, Web::HTML::ActivateTab activate_tab, WebView::ViewImplementation const* source_view) const override
    {
        if (activate_tab == Web::HTML::ActivateTab::Yes) {
            Test::HeadlessApplication::open_navigation_in_new_tab(move(navigation), activate_tab, source_view);
            return;
        }
        WebView::WebContentPage::hold_source_of_navigation(navigation);
        m_held_navigation = move(navigation);
    }

    mutable Optional<Web::HTML::PreparedNavigationDescriptor> m_held_navigation;
};

// A view whose new tabs the application opens, as the browser's UI does, rather than one it makes itself.
class SourceWebView final : public WebView::HeadlessWebView {
public:
    static NonnullOwnPtr<SourceWebView> create(Core::AnonymousBuffer theme, Web::DevicePixelSize window_size)
    {
        auto view = adopt_own(*new SourceWebView(move(theme), window_size));
        MUST(view->initialize_tab(Web::HTML::VisibilityState::Visible));
        return view;
    }

private:
    SourceWebView(Core::AnonymousBuffer theme, Web::DevicePixelSize viewport_size)
        : HeadlessWebView(move(theme), viewport_size)
    {
    }

    virtual WebView::ViewImplementation* create_view_for_new_tab_or_window(WebView::IsPrivate) override { return nullptr; }
};

void middle_click_at(WebView::ViewImplementation& view, Web::DevicePixelPoint position)
{
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseDown,
        .position = position,
        .screen_position = position,
        .button = Web::UIEvents::MouseButton::Middle,
        .buttons = Web::UIEvents::MouseButton::Middle,
        .click_count = 1,
        .browser_data = nullptr,
    });
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseUp,
        .position = position,
        .screen_position = position,
        .button = Web::UIEvents::MouseButton::Middle,
        .click_count = 1,
        .browser_data = nullptr,
    });
}

bool has_client_with_pid(pid_t pid)
{
    bool found = false;
    WebView::WebContentClient::for_each_client([&](WebView::WebContentClient& client) {
        found = client.pid() == pid;
        return found ? IterationDecision::Break : IterationDecision::Continue;
    });
    return found;
}

enum class SourceGoesAway {
    TabCloses,
    ProcessIsKilled,
};

void test_held_navigation_loads_after_its_source_process_is_gone(SourceGoesAway how)
{
    Test::HeadlessTestEnvironment environment { "HeldNavigationSource"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    Test::PageServer server { [&](StringView path) {
        if (path == "/target"sv)
            return Test::PageResponse { .body = "target"sv };
        return Test::PageResponse { .body = R"(<a href="/target" style="display:block;width:800px;height:600px">Link</a>)"sv };
    } };
    auto& loop = Core::EventLoop::current();
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(20), [&] { timed_out = true; });
    timer->start();

    OwnPtr<SourceWebView> source_view = SourceWebView::create(theme, { 800, 600 });
    unsigned loads = 0;
    source_view->on_load_finish = [&](auto const&) { ++loads; };
    loop.spin_until([&] { return loads == 1; });
    source_view->load_from_browser_ui(server.url("127.0.0.1"sv, "/source"sv));
    loop.spin_until([&] { return timed_out || loads == 2; });
    EXPECT(!timed_out);

    middle_click_at(*source_view, { 100, 100 });
    loop.spin_until([&] { return timed_out || app->held_navigation().has_value(); });
    EXPECT(!timed_out);
    if (timed_out)
        return;

    auto source_pid = source_view->page().client().pid();
    if (how == SourceGoesAway::TabCloses) {
        source_view = nullptr;
    } else {
        MUST(Core::System::kill(source_pid, SIGKILL));
    }
    loop.spin_until([&] { return timed_out || !has_client_with_pid(source_pid); });
    EXPECT(!timed_out);

    auto background_view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    Optional<URL::URL> loaded_url;
    unsigned background_loads = 0;
    background_view->on_load_finish = [&](auto const& url) {
        if (++background_loads > 1)
            loaded_url = url;
    };
    loop.spin_until([&] { return timed_out || background_loads == 1; });
    background_view->load(app->held_navigation().release_value());
    loop.spin_until([&] { return timed_out || loaded_url.has_value(); });
    EXPECT(!timed_out);
    EXPECT_EQ(loaded_url, server.url("127.0.0.1"sv, "/target"sv));
}

}

TEST_CASE(held_navigation_loads_after_its_source_tab_closes)
{
    test_held_navigation_loads_after_its_source_process_is_gone(SourceGoesAway::TabCloses);
}

TEST_CASE(held_navigation_loads_after_its_source_process_is_killed)
{
    test_held_navigation_loads_after_its_source_process_is_gone(SourceGoesAway::ProcessIsKilled);
}
