/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/Function.h>
#include <AK/LexicalPath.h>
#include <AK/Utf16String.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibUnicode/TimeZone.h>
#include <LibWebView/Application.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

namespace {

class ApplicationWithTimeZone : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(ApplicationWithTimeZone)

public:
    explicit ApplicationWithTimeZone(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions& request_server_options, WebView::WebContentOptions& web_content_options) override
    {
        Test::HeadlessApplication::create_platform_options(browser_options, request_server_options, web_content_options);
        web_content_options.default_time_zone = "Asia/Kolkata"sv;
    }
};

}

static constexpr auto SHOW_TIME_ZONES = R"js(
    const show = "Intl.DateTimeFormat().resolvedOptions().timeZone + new Date(0).getHours()";
    const worker = new Worker(URL.createObjectURL(new Blob([`onmessage = () => postMessage(${show})`])));
    worker.onmessage = event => {
        document.title = `${eval(show)} ${event.data}`;
        setTimeout(() => worker.postMessage(null), 50);
    };
    worker.postMessage(null);
)js"sv;

static NonnullOwnPtr<WebView::HeadlessWebView> create_view()
{
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    return WebView::HeadlessWebView::create(MUST(Gfx::load_system_theme(theme_path.string())), { 800, 600 });
}

// Returns whether the condition held before the timeout.
static bool spin_until(Function<bool()> condition)
{
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [&] { timed_out = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return timed_out || condition(); });
    return condition();
}

static void set_time_zone_of_system(StringView time_zone)
{
    MUST(Core::Environment::set("TZ"sv, time_zone, Core::Environment::Overwrite::Yes));
}

class TimeZoneRestorer {
public:
    ~TimeZoneRestorer()
    {
        if (m_original_time_zone.has_value())
            set_time_zone_of_system(*m_original_time_zone);
        else
            MUST(Core::Environment::unset("TZ"sv));
        Unicode::clear_system_time_zone_cache();
    }

private:
    Optional<ByteString> m_original_time_zone { Core::Environment::get("TZ"sv).map([](auto value) { return ByteString { value }; }) };
};

TEST_CASE(pages_and_workers_use_the_time_zone_that_the_browser_process_found)
{
    TimeZoneRestorer restorer;

    set_time_zone_of_system("America/Lima"sv);
    Test::HeadlessTestEnvironment environment { "TestSystemTimeZone"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = create_view();
    Utf16String title;
    view->on_title_change = [&](auto const& new_title) { title = new_title; };
    view->run_javascript(MUST(String::from_utf8(SHOW_TIME_ZONES)));
    EXPECT(spin_until([&] { return title == "America/Lima19 America/Lima19"sv; }));

    set_time_zone_of_system("Asia/Tokyo"sv);
    app->system_time_zone_did_change();
    EXPECT(spin_until([&] { return title == "Asia/Tokyo9 Asia/Tokyo9"sv; }));

    view->on_title_change = nullptr;
}

TEST_CASE(open_pages_get_a_time_zone_that_changed_unnoticed_once_another_process_starts)
{
    TimeZoneRestorer restorer;

    set_time_zone_of_system("America/Lima"sv);
    Test::HeadlessTestEnvironment environment { "TestUnnoticedTimeZone"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = create_view();
    Utf16String title;
    view->on_title_change = [&](auto const& new_title) { title = new_title; };
    view->run_javascript(MUST(String::from_utf8(SHOW_TIME_ZONES)));
    EXPECT(spin_until([&] { return title == "America/Lima19 America/Lima19"sv; }));

    set_time_zone_of_system("Asia/Tokyo"sv);
    auto other_view = create_view();
    EXPECT(spin_until([&] { return title == "Asia/Tokyo9 Asia/Tokyo9"sv; }));

    view->on_title_change = nullptr;
}

TEST_CASE(pages_keep_the_time_zone_of_the_command_line_when_that_of_the_system_changes)
{
    Test::HeadlessTestEnvironment environment { "TestCommandLineTimeZone"sv };
    auto app = TRY_OR_FAIL(environment.create_application<ApplicationWithTimeZone>());

    auto view = create_view();
    Vector<Utf16String> titles;
    view->on_title_change = [&](auto const& title) { titles.append(title); };
    view->run_javascript(MUST(String::from_utf8(SHOW_TIME_ZONES)));
    EXPECT(spin_until([&] { return titles.contains_slow("Asia/Kolkata5 Asia/Kolkata5"_utf16); }));

    titles.clear();
    app->system_time_zone_did_change();
    view->run_javascript("document.title = 'changed';"_string);
    EXPECT(spin_until([&] { return titles.size() >= 2; }));
    EXPECT_EQ(titles.last(), "Asia/Kolkata5 Asia/Kolkata5"_utf16);

    view->on_title_change = nullptr;
}
