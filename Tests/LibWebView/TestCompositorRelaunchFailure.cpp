/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Promise.h>
#include <LibCore/System.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/GpuDeviceIdentity.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ProcessManager.h>
#include <LibWebView/Utilities.h>
#include <fcntl.h>
#include <signal.h>
#include <sys/resource.h>

static void kill_compositor()
{
    WebView::Application::process_manager().for_each_process([](WebView::Process& process) {
        if (process.type() == WebView::ProcessType::Compositor)
            MUST(Core::System::kill(process.pid(), SIGKILL));
    });
}

namespace {

enum class FirstLaunch {
    FindsNoExecutable,
    LosesCompositor,
};

template<FirstLaunch first_launch>
class FailingFirstLaunchApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(FailingFirstLaunchApplication)

public:
    explicit FailingFirstLaunchApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    // In test mode, the Hub only asks for this right before it launches a Compositor.
    virtual Optional<Gfx::GpuDeviceIdentity> platform_presentation_gpu_device() const override
    {
        if constexpr (first_launch == FirstLaunch::FindsNoExecutable) {
            WebView::Application::the().clear_helper_executables_for_testing();
            WebView::set_helper_process_directory_for_testing("/no-helpers"sv);
        }
        return {};
    }

    // The Hub asks for this once the process of the Compositor runs, before it connects to it for presentation.
    virtual bool platform_reports_scroll_momentum() const override
    {
        if constexpr (first_launch == FirstLaunch::LosesCompositor) {
            if (!exchange(m_has_lost_compositor, true))
                kill_compositor();
        }
        return Test::HeadlessApplication::platform_reports_scroll_momentum();
    }

private:
    mutable bool m_has_lost_compositor { false };
};

}

TEST_CASE(a_compositor_that_ends_during_startup_is_launched_again)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorRelaunchFailure"sv };

    auto app = TRY_OR_FAIL(environment.create_application<FailingFirstLaunchApplication<FirstLaunch::LosesCompositor>>());
    EXPECT(!app->has_compositor_process());

    Core::EventLoop::current().spin_until([&] { return app->has_compositor_process(); });
    EXPECT_EQ(app->compositor_restart_count(), 1u);
}

TEST_CASE(a_compositor_that_cannot_start_ends_the_startup_with_an_error)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorRelaunchFailure"sv };

    auto app = environment.create_application<FailingFirstLaunchApplication<FirstLaunch::FindsNoExecutable>>();
    WebView::set_helper_process_directory_for_testing({});
    EXPECT(app.is_error());
}

TEST_CASE(a_compositor_that_cannot_be_relaunched_at_once_is_relaunched_later)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorRelaunchFailure"sv };

    auto app = TRY_OR_FAIL(environment.create_application());
    Core::EventLoop::current().spin_until([&] { return app->has_compositor_process(); });
    auto generation = app->compositor_generation();
    auto restart_count = app->compositor_restart_count();

    // With no helper binaries where the Hub looks for them, the replacement can't be launched.
    app->clear_helper_executables_for_testing();
    WebView::set_helper_process_directory_for_testing(LexicalPath::join(environment.directory(), "no-helpers"sv).string());

    kill_compositor();
    // The crash counts once, and the launch that failed counts again when it's tried again.
    Core::EventLoop::current().spin_until([&] { return app->compositor_restart_count() >= restart_count + 2; });

    WebView::set_helper_process_directory_for_testing({});
    Core::EventLoop::current().spin_until([&] { return app->has_compositor_process(); });
    EXPECT(app->compositor_generation() > generation);
}

TEST_CASE(crashes_of_a_compositor_that_ran_for_a_while_do_not_add_up)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorRelaunchFailure"sv };

    auto app = TRY_OR_FAIL(environment.create_application());
    app->set_compositor_stable_uptime_for_testing(AK::Duration::zero());
    Core::EventLoop::current().spin_until([&] { return app->has_compositor_process(); });

    // More crashes than the restart limit, each of which starts the count over.
    for (size_t i = 0; i < 5; ++i) {
        auto generation = app->compositor_generation();
        kill_compositor();
        Core::EventLoop::current().spin_until([&] { return app->compositor_generation() > generation && app->has_compositor_process(); });
        EXPECT_EQ(app->compositor_restart_count(), 1u);
    }
}

TEST_CASE(an_iframe_with_a_pending_history_entry_paints_after_compositor_reconnect)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorRelaunchFailure"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(theme, { 320, 200 });
    auto& loop = Core::EventLoop::current();
    bool loaded = false;
    view->on_load_finish = [&](auto const&) { loaded = true; };
    loop.spin_until([&] { return loaded && app->has_compositor_process(); });

    RefPtr<Core::Promise<Empty>> resume_history;
    view->traversable().append_history_queue_steps([&](auto done) { resume_history = move(done); });
    loop.spin_until([&] { return !!resume_history; });
    bool ready = false;
    view->on_title_change = [&](auto const& title) { ready = title == "ready"sv; };
    view->run_javascript(R"js(
        const child = document.createElement("iframe");
        child.style.background = "magenta";
        document.body.append(child);
        child.contentDocument.body.style.background = "lime";
        document.title = "ready";
    )js"_string);
    loop.spin_until([&] { return ready; });

    auto sample_iframe = [&] {
        Optional<Gfx::Color> pixel;
        auto request = app->request_screenshot(view->page(), [&](auto screenshot) {
            VERIFY(screenshot.has_value());
            pixel = screenshot->bitmap()->get_pixel(50, 50);
        });
        view->page().async_take_document_screenshot(request, true);
        loop.spin_until([&] { return pixel.has_value(); });
        return pixel.release_value();
    };

    EXPECT_EQ(sample_iframe(), Gfx::Color(0, 255, 0));
    auto generation = app->compositor_generation();
    kill_compositor();
    loop.spin_until([&] { return app->has_compositor_process() && app->compositor_generation() > generation; });
    EXPECT_EQ(sample_iframe(), Gfx::Color(0, 255, 0));

    resume_history->resolve({});
    bool drained = false;
    view->traversable().append_history_queue_steps([&](auto done) {
        drained = true;
        done->resolve({});
    });
    loop.spin_until([&] { return drained; });
    EXPECT_EQ(sample_iframe(), Gfx::Color(0, 255, 0));
}

// The Compositor connections of macOS are Mach ports, which take no file descriptors.
#ifndef AK_OS_MACOS
namespace {

class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options) override
    {
        // A headless browser shows no crashed page.
        browser_options.headless_mode.clear();
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        web_content_options.is_test_mode = WebView::IsTestMode::Yes;
    }

    // The Hub asks for this as it finishes launching a Compositor, before it reconnects the page processes. Taking
    // the file descriptors away then leaves the launch alone, and makes every reconnect fail.
    virtual bool platform_scrollbar_track_press_jumps() const override
    {
        if (exhaust_descriptors_after_next_launch) {
            exhaust_descriptors_after_next_launch = false;
            VERIFY(getrlimit(RLIMIT_NOFILE, &original_descriptor_limit) == 0);
            auto lowest_free_descriptor = MUST(Core::System::open("/dev/null"sv, O_RDONLY));
            MUST(Core::System::close(lowest_free_descriptor));
            // One descriptor is left, for the connection that the new Compositor hands over, but not the two that a
            // socket pair takes.
            auto exhausted_descriptor_limit = original_descriptor_limit;
            exhausted_descriptor_limit.rlim_cur = static_cast<rlim_t>(lowest_free_descriptor + 1);
            VERIFY(setrlimit(RLIMIT_NOFILE, &exhausted_descriptor_limit) == 0);
            descriptors_were_exhausted = true;
            // The reconnects run before the event loop's next turn.
            Core::deferred_invoke([this] {
                VERIFY(setrlimit(RLIMIT_NOFILE, &original_descriptor_limit) == 0);
                descriptor_limit_was_restored = true;
            });
        }
        return Test::HeadlessApplication::platform_scrollbar_track_press_jumps();
    }

    mutable bool exhaust_descriptors_after_next_launch { false };
    mutable bool descriptors_were_exhausted { false };
    mutable bool descriptor_limit_was_restored { false };
    mutable rlimit original_descriptor_limit {};
};

}

TEST_CASE(a_page_process_that_cannot_reconnect_to_a_relaunched_compositor_is_ended)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorRelaunchFailure"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    auto url = URL::Parser::basic_parse("data:text/html,page"sv).release_value();
    view->load_from_browser_ui(url);
    Core::EventLoop::current().spin_until([&] { return loads_finished >= 1 && app->has_compositor_process(); });
    auto generation = app->compositor_generation();

    app->exhaust_descriptors_after_next_launch = true;
    kill_compositor();
    Core::EventLoop::current().spin_until([&] { return view->crash_overlay_active() && app->descriptor_limit_was_restored; });
    EXPECT(app->descriptors_were_exhausted);
    EXPECT(app->has_compositor_process());
    EXPECT(app->compositor_generation() > generation);

    auto loads_before_reload = loads_finished;
    view->load_from_browser_ui(url);
    // The crash overlay clears once the new process presents a frame, which can come after the load finishes.
    Core::EventLoop::current().spin_until([&] { return loads_finished > loads_before_reload && !view->crash_overlay_active(); });
}
#endif
