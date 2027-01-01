/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/AllOf.h>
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
#include <LibWebView/PageHost.h>
#include <LibWebView/ProcessManager.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentPage.h>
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

struct NestingLog {
    NestingLog(WebView::CompositorContextNesting& nesting)
        : m_nesting(nesting)
    {
        m_nesting.on_nest_for_testing = [this](auto context_id, auto parent_context_id) {
            entries.append({ context_id, parent_context_id });
        };
    }
    ~NestingLog() { m_nesting.on_nest_for_testing = nullptr; }

    Vector<Optional<Web::CompositorContextId>> parents_given_to(Web::CompositorContextId context_id) const
    {
        Vector<Optional<Web::CompositorContextId>> parents;
        for (auto const& entry : entries) {
            if (entry.context_id == context_id)
                parents.append(entry.parent_context_id);
        }
        return parents;
    }

    struct Entry {
        Web::CompositorContextId context_id;
        Optional<Web::CompositorContextId> parent_context_id;
    };
    Vector<Entry> entries;

private:
    WebView::CompositorContextNesting& m_nesting;
};

static constexpr auto s_wait = AK::Duration::from_seconds(30);

TEST_CASE(a_remote_layer_handle_belongs_only_to_the_host_that_requested_it)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorRelaunchFailure"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    VERIFY(Test::spin_until([application = app.ptr()] { return application->has_compositor_process(); }, s_wait));

    IGNORE_USE_IN_ESCAPING_LAMBDA unsigned handles_of_destroyed_host = 0;
    IGNORE_USE_IN_ESCAPING_LAMBDA unsigned handles_of_host = 0;
    IGNORE_USE_IN_ESCAPING_LAMBDA bool last_handle_arrived = false;
    WebView::PageHost::create(1, [&](auto) { ++handles_of_destroyed_host; });
    WebView::PageHost::destroy(1);
    WebView::PageHost::create(1, [&]([[maybe_unused]] auto handle) {
#if !defined(AK_OS_MACOS) && !defined(AK_OS_WINDOWS)
        EXPECT(handle.kind == Compositing::RemoteLayerHostKind::None);
#endif
        ++handles_of_host;
    });
    EXPECT_EQ(handles_of_host, 0u);
    // The handles arrive in the order of their requests.
    WebView::PageHost::create(2, [&](auto) { last_handle_arrived = true; });
    EXPECT(Test::spin_until([&] { return last_handle_arrived; }, s_wait));
    EXPECT_EQ(handles_of_destroyed_host, 0u);
    EXPECT_EQ(handles_of_host, 1u);
    WebView::PageHost::destroy(1);
    WebView::PageHost::destroy(2);
}

TEST_CASE(a_compositor_that_dies_before_sending_a_layer_handle)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorRelaunchFailure"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    VERIFY(Test::spin_until([application = app.ptr()] { return application->has_compositor_process(); }, s_wait));

    auto fallback = Core::Promise<Empty>::construct();
    kill_compositor();
    WebView::PageHost::create(1, [fallback](auto handle) {
        EXPECT(handle.kind == Compositing::RemoteLayerHostKind::None);
        fallback->resolve(Empty {});
    });
    EXPECT(Test::spin_until([fallback] { return fallback->is_resolved(); }, s_wait));
    WebView::PageHost::destroy(1);
}

static String page_with_frame_of(Test::PageServer const& server, StringView host)
{
    return MUST(String::formatted("<!DOCTYPE html><iframe src='{}'></iframe>", server.url(host, "/frame"sv)));
}

TEST_CASE(a_removed_frame_of_another_process_is_no_longer_nested)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorRelaunchFailure"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    Test::PageServer server { [&](StringView path) {
        if (path == "/"sv)
            return Test::PageResponse { .body = "<!DOCTYPE html><body>"sv };
        return Test::PageResponse { .body = "<!DOCTYPE html><body style='background: lime'>"sv };
    } };
    auto frame_url = server.url("127.0.0.1"sv, "/frame"sv);

    auto view = WebView::HeadlessWebView::create(theme, { 200, 200 });
    bool loaded = false;
    view->on_load_finish = [&](auto const& url) { loaded = url.path_segment_count() == 1 && url.serialize_path() == "/"sv; };
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return loaded && app->has_compositor_process(); }, s_wait));

    auto& traversable = view->traversable();
    auto& nesting = app->compositor_context_nesting();
    auto add_frame = [&] {
        view->run_javascript(MUST(String::formatted("document.body.append(Object.assign(document.createElement('iframe'), {{ src: '{}' }}))", frame_url)));
        VERIFY(Test::spin_until([&] { return nesting.nesting_count() == 1; }, s_wait));
    };
    auto remove_frame = [&] {
        view->run_javascript("document.querySelector('iframe').remove()"_string);
        VERIFY(Test::spin_until([&] { return traversable.children().is_empty(); }, s_wait));
    };

    add_frame();
    auto context_id = traversable.children()[0]->hosted_state()->compositor_context_id.value();
    auto parent_context_id = traversable.hosted_state()->compositor_context_id.value();
    EXPECT(TRY_OR_FAIL(app->parent_of_compositor_context_for_testing(context_id)) == parent_context_id);

    NestingLog log { nesting };
    remove_frame();
    EXPECT_EQ(nesting.nesting_count(), 0u);
    EXPECT(log.parents_given_to(context_id) == Vector<Optional<Web::CompositorContextId>> { OptionalNone {} });

    auto generation = app->compositor_generation();
    kill_compositor();
    VERIFY(Test::spin_until([&] { return app->has_compositor_process() && app->compositor_generation() > generation; }, s_wait));
    EXPECT_EQ(log.parents_given_to(context_id).size(), 1u);

    for (size_t i = 0; i < 100; ++i) {
        add_frame();
        remove_frame();
    }
    EXPECT_EQ(nesting.nesting_count(), 0u);
}

TEST_CASE(frames_of_a_replaced_document_are_never_nested_in_the_new_one)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorRelaunchFailure"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    String page;
    String next_page;
    Test::PageServer server { [&](StringView path) {
        if (path == "/"sv)
            return Test::PageResponse { .body = page };
        if (path == "/next"sv)
            return Test::PageResponse { .body = next_page };
        return Test::PageResponse { .body = "<!DOCTYPE html><body style='background: lime'>"sv };
    } };
    page = page_with_frame_of(server, "127.0.0.1"sv);
    next_page = page_with_frame_of(server, "127.0.0.1"sv);

    auto view = WebView::HeadlessWebView::create(theme, { 200, 200 });
    auto& nesting = app->compositor_context_nesting();
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return nesting.nesting_count() == 1; }, s_wait));

    auto& traversable = view->traversable();
    auto old_context_id = traversable.children()[0]->hosted_state()->compositor_context_id.value();
    auto old_parent_context_id = traversable.hosted_state()->compositor_context_id.value();

    NestingLog log { nesting };

    view->load_from_browser_ui(server.url("other.localhost"sv, "/next"sv));
    auto new_frame_is_nested = [&] {
        auto parent_context_id = traversable.hosted_state()->compositor_context_id;
        if (parent_context_id == old_parent_context_id || traversable.children().size() != 1 || nesting.nesting_count() != 1)
            return false;
        auto context_id = traversable.children()[0]->hosted_state()->compositor_context_id;
        return context_id.has_value() && context_id != old_context_id;
    };
    VERIFY(Test::spin_until([&] { return new_frame_is_nested(); }, s_wait));

    EXPECT(log.parents_given_to(old_context_id) == Vector<Optional<Web::CompositorContextId>> { OptionalNone {} });

    auto new_context_id = traversable.children()[0]->hosted_state()->compositor_context_id.value();
    auto new_parent_context_id = traversable.hosted_state()->compositor_context_id.value();
    EXPECT(all_of(log.parents_given_to(new_context_id), [&](auto const& parent) { return parent == new_parent_context_id; }));
    EXPECT(TRY_OR_FAIL(app->parent_of_compositor_context_for_testing(new_context_id)) == new_parent_context_id);
}

TEST_CASE(a_tab_that_goes_away_leaves_no_frame_nested)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorRelaunchFailure"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    String page;
    Test::PageServer server { [&](StringView path) {
        if (path == "/"sv)
            return Test::PageResponse { .body = page };
        return Test::PageResponse { .body = "<!DOCTYPE html><body style='background: lime'>"sv };
    } };
    page = page_with_frame_of(server, "127.0.0.1"sv);

    auto& nesting = app->compositor_context_nesting();
    enum class Ending {
        CloseRequest,
        WindowClose,
        PageProcessCrash,
    };
    for (auto ending : { Ending::CloseRequest, Ending::WindowClose, Ending::PageProcessCrash }) {
        OwnPtr<WebView::HeadlessWebView> view = WebView::HeadlessWebView::create(theme, { 200, 200 });
        bool closed = false;
        view->on_close = [&] { closed = true; };
        view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
        VERIFY(Test::spin_until([&] { return nesting.nesting_count() == 1; }, s_wait));

        auto& traversable = view->traversable();
        auto context_id = traversable.children()[0]->hosted_state()->compositor_context_id.value();
        NestingLog log { nesting };
        switch (ending) {
        case Ending::CloseRequest:
            view->request_close();
            break;
        case Ending::WindowClose:
            view->run_javascript("window.close()"_string);
            break;
        case Ending::PageProcessCrash:
            MUST(Core::System::kill(traversable.display_page()->client().pid(), SIGKILL));
            break;
        }
        if (ending != Ending::PageProcessCrash) {
            VERIFY(Test::spin_until([&] { return closed; }, s_wait));
            view = nullptr;
        }
        EXPECT(Test::spin_until([&] { return nesting.nesting_count() == 0; }, s_wait));
        EXPECT(log.parents_given_to(context_id) == Vector<Optional<Web::CompositorContextId>> { OptionalNone {} });
    }
}

TEST_CASE(frames_paint_after_compositor_reconnect)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorRelaunchFailure"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    // The page and one of its frames are of one site, and nest a frame of the other site, which nests one of its own.
    String page;
    String frame_of_other_site;
    Test::PageServer server { [&](StringView path) {
        if (path == "/"sv)
            return Test::PageResponse { .body = page };
        if (path == "/other"sv)
            return Test::PageResponse { .body = frame_of_other_site };
        if (path == "/blue"sv)
            return Test::PageResponse { .body = "<!DOCTYPE html><body style='background: blue'>"sv };
        return Test::PageResponse { .body = "<!DOCTYPE html><body style='background: fuchsia'>"sv };
    } };
    constexpr auto frame_style = "position: absolute; top: 0; border: 0"sv;
    page = MUST(String::formatted(
        "<!DOCTYPE html><iframe src='/blue' style='{0}; left: 0; width: 150px; height: 150px'></iframe>"
        "<iframe src='{1}' style='{0}; left: 160px; width: 300px; height: 200px'></iframe>",
        frame_style, server.url("127.0.0.1"sv, "/other"sv)));
    frame_of_other_site = MUST(String::formatted(
        "<!DOCTYPE html><body style='background: lime'>"
        "<iframe src='/fuchsia' style='{}; left: 110px; width: 100px; height: 100px'></iframe>",
        frame_style));

    auto view = WebView::HeadlessWebView::create(theme, { 480, 220 });
    auto& loop = Core::EventLoop::current();
    bool loaded = false;
    view->on_load_finish = [&](auto const& url) { loaded = url.path_segment_count() == 1 && url.serialize_path() == "/"sv; };
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    loop.spin_until([&] { return loaded && app->has_compositor_process(); });

    auto& traversable = view->traversable();
    VERIFY(traversable.children().size() == 2);
    auto& other_site = *traversable.children()[1];
    VERIFY(other_site.children().size() == 1);
    EXPECT(view->page().hosts_active_document_of(*traversable.children()[0]));
    EXPECT(!view->page().hosts_active_document_of(other_site));
    EXPECT(!view->page().hosts_active_document_of(*other_site.children()[0]));

    struct Sample {
        Gfx::IntPoint point;
        Gfx::Color color;
    };
    Array const samples {
        Sample { { 50, 50 }, Gfx::Color(0, 0, 255) },
        Sample { { 300, 150 }, Gfx::Color(0, 255, 0) },
        Sample { { 320, 50 }, Gfx::Color(255, 0, 255) },
    };
    // Frames of other processes paint once their own frames reach the compositor, so screenshots are taken until all of
    // them are there, or the test gives up.
    auto frames_painted = [&] {
        bool painted = false;
        Optional<Compositing::ScreenshotRequestId> pending_request;
        auto done = Test::spin_until([&] {
            if (painted || pending_request.has_value())
                return painted;
            pending_request = app->request_screenshot(view->page(), [&](auto screenshot) {
                VERIFY(screenshot.has_value());
                painted = all_of(samples, [&](auto const& sample) {
                    return screenshot->bitmap()->get_pixel(sample.point.x(), sample.point.y()) == sample.color;
                });
                pending_request.clear();
            });
            view->page().async_take_document_screenshot(*pending_request, true);
            return false;
        });
        if (pending_request.has_value())
            app->cancel_screenshot(*pending_request);
        return done;
    };

    EXPECT(frames_painted());
    auto generation = app->compositor_generation();
    kill_compositor();
    loop.spin_until([&] { return app->has_compositor_process() && app->compositor_generation() > generation; });
    EXPECT(frames_painted());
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
