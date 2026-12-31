/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/Array.h>
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/SystemTheme.h>
#include <LibPlatformFeatures/Build.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebView/Application.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ProcessManager.h>
#include <LibWebView/SystemProbeClient.h>
#include <LibWebView/Utilities.h>
#include <signal.h>

namespace WebView {

struct SystemProbeTestAccess {
    static NonnullOwnPtr<Core::File> replace_probe(Application& app)
    {
        auto& probe = *app.m_system_probe;
        probe.terminate_probe();
        auto pipe = MUST(Core::System::pipe2(O_CLOEXEC));
        probe.m_output = MUST(Core::File::adopt_handle(move(pipe[0]), Core::File::OpenMode::Read));
        probe.start_reading();
        return MUST(Core::File::adopt_handle(move(pipe[1]), Core::File::OpenMode::Write));
    }

    static void expire_startup_deadline(Application& app)
    {
        app.m_platform_features_startup_timer->restart(AK::Duration::zero());
        Core::EventLoop::current().spin_until([&] { return !app.m_platform_features_startup_timer && app.has_compositor_process(); });
    }

    static void hold_off_startup_deadline(Application& app)
    {
        app.m_platform_features_startup_timer->restart(AK::Duration::from_seconds(60 * 60));
    }

    static void pretend_lost_compositor_had_other_features(Application& app)
    {
        app.m_compositor_launched_features = "other features"sv;
    }

    static void wait_for_compositor_relaunch_timer(Application& app)
    {
        Core::EventLoop::current().spin_until([&] { return !app.m_compositor_relaunch_timer; });
    }

    static void wait_for_probe(Application& app)
    {
        Core::EventLoop::current().spin_until([&] { return app.m_system_probe->has_finished(); });
    }

    static void time_out(Application& app)
    {
        auto timer = app.m_system_probe->m_timeout_timer;
        EXPECT(timer->is_active());
        timer->stop();
        timer->on_timeout();
    }
};

}

using WebView::SystemProbeTestAccess;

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
        browser_options.headless_mode.clear();
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        // Outside test mode, the Compositor is launched from what the system probe reports.
        web_content_options.is_test_mode = WebView::IsTestMode::No;
    }
};

class LosesFirstCompositorApplication final : public TestApplication {
    WEB_VIEW_APPLICATION(LosesFirstCompositorApplication)

public:
    explicit LosesFirstCompositorApplication(Optional<ByteString> ladybird_binary_path)
        : TestApplication(move(ladybird_binary_path))
    {
    }

    // The Hub asks for this once the process of the Compositor runs, before it connects to it for presentation.
    virtual bool platform_reports_scroll_momentum() const override
    {
        if (!exchange(m_has_lost_compositor, true)) {
            WebView::Application::process_manager().for_each_process([](WebView::Process& process) {
                if (process.type() == WebView::ProcessType::Compositor)
                    MUST(Core::System::kill(process.pid(), SIGKILL));
            });
        }
        return TestApplication::platform_reports_scroll_momentum();
    }

private:
    mutable bool m_has_lost_compositor { false };
};

}

TEST_CASE(a_compositor_lost_during_startup_is_launched_again_once_the_platform_features_are_current)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorStartup"sv };
    // Painting on the CPU needs no facts, so the first Compositor doesn't wait for the probe.
    Array arguments { "--temporary-profile"sv, "--force-cpu-painting"sv };
    auto app = TRY_OR_FAIL(environment.create_application<LosesFirstCompositorApplication>(arguments));
    auto output = SystemProbeTestAccess::replace_probe(*app);
    SystemProbeTestAccess::hold_off_startup_deadline(*app);
    EXPECT(!app->has_compositor_process());

    SystemProbeTestAccess::wait_for_compositor_relaunch_timer(*app);
    EXPECT(!app->has_compositor_process());
    EXPECT_EQ(app->compositor_restart_count(), 0u);

    SystemProbeTestAccess::expire_startup_deadline(*app);
    EXPECT_EQ(app->compositor_restart_count(), 1u);
}

TEST_CASE(a_compositor_lost_during_startup_does_not_count_as_crashed_if_the_platform_features_changed)
{
    for (auto features_change_before_retry : { false, true }) {
        Test::HeadlessTestEnvironment environment { "TestCompositorStartup"sv };
        Array arguments { "--temporary-profile"sv, "--force-cpu-painting"sv };
        auto app = TRY_OR_FAIL(environment.create_application<LosesFirstCompositorApplication>(arguments));
        auto output = SystemProbeTestAccess::replace_probe(*app);
        SystemProbeTestAccess::hold_off_startup_deadline(*app);
        SystemProbeTestAccess::pretend_lost_compositor_had_other_features(*app);

        if (!features_change_before_retry)
            SystemProbeTestAccess::wait_for_compositor_relaunch_timer(*app);
        SystemProbeTestAccess::expire_startup_deadline(*app);
        EXPECT_EQ(app->compositor_restart_count(), 0u);
    }
}

TEST_CASE(a_tab_opened_before_the_compositor_launches_paints_once_it_does)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorStartup"sv };
    // A temporary profile has no facts cached by an earlier probe, so the Compositor waits for this one.
    Array arguments { "--temporary-profile"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>(arguments));
    EXPECT(!app->has_compositor_process());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    EXPECT(!app->has_compositor_process());

    bool painted = false;
    view->on_ready_to_paint = [&] { painted = true; };
    view->load_from_browser_ui(URL::Parser::basic_parse("data:text/html,<p>painted"sv).release_value());
    Core::EventLoop::current().spin_until([&] { return painted; });
    view->on_ready_to_paint = nullptr;

    EXPECT(app->has_compositor_process());
}

TEST_CASE(a_video_that_starts_before_the_compositor_launches_plays_once_it_does)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorStartup"sv };
    Array arguments { "--temporary-profile"sv, "--enable-autoplay"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>(arguments));

    // The tests run from this directory.
    auto video_path = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Assets/blue-with-second-in-gray-64x36.webm"sv));
    auto page_path = LexicalPath::join(environment.directory(), "video.html"sv).string();
    auto page = TRY_OR_FAIL(Core::File::open(page_path, Core::File::OpenMode::Write));
    TRY_OR_FAIL(page->write_formatted("<video autoplay muted src=\"{}\" oncanplay=\"document.title = 'canplay'\"></video>", URL::create_with_file_scheme(video_path)->serialize()));
    page->close();

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });

    bool can_play = false;
    view->on_title_change = [&](auto const& title) { can_play = title == "canplay"sv; };
    view->load_from_browser_ui(URL::create_with_file_scheme(page_path).release_value());
    EXPECT(!app->has_compositor_process());
    Core::EventLoop::current().spin_until([&] { return can_play; });
    view->on_title_change = nullptr;
}

static ByteString facts_cache_path()
{
    return LexicalPath::join(WebView::Application::profile().paths().cache, "SystemFacts.json"sv).string();
}

TEST_CASE(a_probe_report_already_in_the_pipe_is_read_before_timing_out)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorStartup"sv };
    Array arguments { "--temporary-profile"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>(arguments));
    auto output = SystemProbeTestAccess::replace_probe(*app);
    PlatformFeatures::SystemFacts facts;
    facts.gpu.emplace();
    facts.gpu->device_name = "Test GPU"_string;
    TRY_OR_FAIL(output->write_formatted("{}{}", ByteString::repeated(' ', 4096), facts.to_json().serialized()));
    output->close();

    bool called = false;
    app->when_platform_features_are_current([&] {
        called = true;
        EXPECT(app->describe_platform_features_for_report({}).contains("GPU device: Test GPU"sv));
    });
    SystemProbeTestAccess::time_out(*app);
    EXPECT(called);
    EXPECT(app->has_compositor_process());
    auto report = app->platform_features_report();
    EXPECT(!report.has("probe_failure"sv));
    EXPECT(TRY_OR_FAIL(PlatformFeatures::SystemFacts::from_json(*report.get_object("facts"sv))) == facts);
    EXPECT(FileSystem::exists(facts_cache_path()));
}

static void seed_facts_cache()
{
    auto cache = MUST(Core::File::open(facts_cache_path(), Core::File::OpenMode::Write));
    MUST(cache->write_until_depleted("cached facts"sv.bytes()));
}

static ByteString read_facts_cache()
{
    auto cache = MUST(Core::File::open(facts_cache_path(), Core::File::OpenMode::Read));
    return ByteString::copy(MUST(cache->read_until_eof()));
}

TEST_CASE(reports_describe_the_gpu_that_direct3d_found)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorStartup"sv };
    Array arguments { "--temporary-profile"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>(arguments));
    auto output = SystemProbeTestAccess::replace_probe(*app);
    PlatformFeatures::SystemFacts facts;
    facts.direct3d.emplace();
    facts.direct3d->vendor_id = 0x10de;
    facts.direct3d->device_id = 0x2204;
    facts.direct3d->device_name = "Test GPU"_string;
    facts.direct3d->driver_version = "32.0.16.1088"_string;
    auto json = facts.to_json().serialized();
    TRY_OR_FAIL(output->write_until_depleted(json.bytes()));
    output->close();

    SystemProbeTestAccess::wait_for_probe(*app);
    EXPECT(app->describe_platform_features_for_report({}).contains("GPU device: Test GPU (10de:2204)\nGPU driver: 32.0.16.1088\n"sv));
}

TEST_CASE(a_late_probe_report_updates_the_compositor_and_the_cache)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorStartup"sv };
    Array arguments { "--temporary-profile"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>(arguments));
    auto output = SystemProbeTestAccess::replace_probe(*app);
    seed_facts_cache();

    PlatformFeatures::SystemFacts facts;
    facts.gpu.emplace();
    facts.gpu->device_name = "Late GPU"_string;
    auto json = facts.to_json().serialized();
    TRY_OR_FAIL(output->write_until_depleted(json.bytes().slice(0, 1)));
    SystemProbeTestAccess::expire_startup_deadline(*app);
    EXPECT(!app->platform_features_report().has("probe_failure"sv));
    EXPECT(!app->describe_platform_features_for_report({}).contains("Platform probe failure"sv));
    EXPECT_EQ(read_facts_cache(), "cached facts"sv);
    auto generation = app->compositor_generation();
    if constexpr (PlatformFeatures::this_build.paints_through_vulkan)
        EXPECT(!app->compositor_gpu_painting_enabled());

    TRY_OR_FAIL(output->write_until_depleted(json.bytes().slice(1)));
    output->close();
    SystemProbeTestAccess::wait_for_probe(*app);
    auto report = app->platform_features_report();
    EXPECT(!report.has("probe_failure"sv));
    EXPECT(TRY_OR_FAIL(PlatformFeatures::SystemFacts::from_json(*report.get_object("facts"sv))) == facts);
    EXPECT(app->describe_platform_features_for_report({}).contains("GPU device: Late GPU"sv));
    auto contents = read_facts_cache();
    auto cache = TRY_OR_FAIL(JsonValue::from_string(contents));
    EXPECT(TRY_OR_FAIL(PlatformFeatures::SystemFacts::from_json(*cache.as_object().get_object("facts"sv))) == facts);
    if constexpr (PlatformFeatures::this_build.paints_through_vulkan)
        Core::EventLoop::current().spin_until([&] { return app->compositor_generation() > generation; });
    else
        EXPECT_EQ(app->compositor_generation(), generation);
    EXPECT(app->compositor_gpu_painting_enabled());
    EXPECT_EQ(app->compositor_restart_count(), 0u);
}

TEST_CASE(platform_feature_callbacks_run_at_the_startup_deadline_while_the_probe_is_pending)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorStartup"sv };
    Array arguments { "--temporary-profile"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>(arguments));
    auto output = SystemProbeTestAccess::replace_probe(*app);

    unsigned calls = 0;
    app->when_platform_features_are_current([&] { ++calls; });
    EXPECT_EQ(calls, 0u);
    SystemProbeTestAccess::expire_startup_deadline(*app);
    EXPECT_EQ(calls, 1u);
    app->when_platform_features_are_current([&] { ++calls; });
    EXPECT_EQ(calls, 2u);

    SystemProbeTestAccess::time_out(*app);
    EXPECT_EQ(calls, 2u);
}

TEST_CASE(a_hung_probe_fails_only_at_the_hard_deadline)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorStartup"sv };
    Array arguments { "--temporary-profile"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>(arguments));
    auto output = SystemProbeTestAccess::replace_probe(*app);
    seed_facts_cache();

    SystemProbeTestAccess::expire_startup_deadline(*app);
    EXPECT(FileSystem::exists(facts_cache_path()));
    if (app->platform_features_report().has("probe_failure"sv)) {
        FAIL("The probe failed at the startup deadline");
        return;
    }
    SystemProbeTestAccess::time_out(*app);
    EXPECT(app->platform_features_report().get_string("probe_failure"sv) == "It did not report in time"sv);
    EXPECT(!FileSystem::exists(facts_cache_path()));
}

TEST_CASE(a_probe_that_closes_its_pipe_without_a_valid_report_invalidates_the_cache)
{
    for (auto report : { ""sv, "invalid"sv }) {
        Test::HeadlessTestEnvironment environment { "TestCompositorStartup"sv };
        Array arguments { "--temporary-profile"sv };
        auto app = TRY_OR_FAIL(environment.create_application<TestApplication>(arguments));
        auto output = SystemProbeTestAccess::replace_probe(*app);
        seed_facts_cache();
        SystemProbeTestAccess::expire_startup_deadline(*app);
        if (!report.is_empty())
            TRY_OR_FAIL(output->write_until_depleted(report.bytes()));
        output->close();

        SystemProbeTestAccess::wait_for_probe(*app);
        auto reason = report.is_empty() ? "It exited without a report"sv : "Its report could not be understood"sv;
        EXPECT(app->platform_features_report().get_string("probe_failure"sv) == reason);
        EXPECT(!FileSystem::exists(facts_cache_path()));
    }
}
