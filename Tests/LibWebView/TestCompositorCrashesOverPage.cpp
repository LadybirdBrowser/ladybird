/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <LibCore/EventLoop.h>
#include <LibTest/TestCase.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CompositorCrashTally.h>
#include <LibWebView/CrashReport.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentClient.h>

namespace {

// In test mode, the Compositor has no crash handler, and so it never names the page it worked for.
// By default, it paints on the CPU, since creating a GPU device after each crash can take longer than a test waits.
class CrashHandlingApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(CrashHandlingApplication)

public:
    explicit CrashHandlingApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options) override
    {
        browser_options.headless_mode.clear();
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        web_content_options.is_test_mode = WebView::IsTestMode::No;
        web_content_options.expose_internals_object = WebView::ExposeInternalsObject::Yes;
        web_content_options.force_cpu_painting = paints_on_gpu() ? WebView::ForceCPUPainting::No : WebView::ForceCPUPainting::Yes;
    }

private:
    virtual bool paints_on_gpu() const { return false; }
};

class GPUPaintingApplication final : public CrashHandlingApplication {
    WEB_VIEW_APPLICATION(GPUPaintingApplication)

public:
    explicit GPUPaintingApplication(Optional<ByteString> ladybird_binary_path)
        : CrashHandlingApplication(move(ladybird_binary_path))
    {
    }

private:
    virtual bool paints_on_gpu() const override { return true; }
};

}

// It takes three restarts and another crash, unless one of them doesn't count.
static constexpr size_t maximum_crash_count = 8;

static NonnullOwnPtr<WebView::HeadlessWebView> create_loaded_view()
{
    auto view = Test::create_view();
    bool has_loaded = false;
    view->on_load_finish = [&](auto const&) { has_loaded = true; };
    EXPECT(Test::spin_until([&] { return has_loaded; }));
    view->on_load_finish = nullptr;
    return view;
}

static bool crash_compositor(WebView::Application& app, auto const& crash, Function<bool()> ends_otherwise = [] { return false; })
{
    if (!Test::spin_until([&] { return app.has_compositor_process(); }))
        return false;
    auto generation = app.compositor_generation();
    crash();
    return Test::spin_until([&] { return ends_otherwise() || (app.compositor_generation() > generation && app.has_compositor_process()); });
}

static bool can_take_screenshot(WebView::Application& app, WebView::HeadlessWebView& view)
{
    Optional<bool> was_taken;
    auto request = app.request_screenshot(view.page(), [&](auto screenshot) { was_taken = screenshot.has_value(); });
    view.page().async_take_document_screenshot(request, true);
    if (!Test::spin_until([&] { return was_taken.has_value(); })) {
        app.cancel_screenshot(request);
        return false;
    }
    return *was_taken;
}

TEST_CASE(tally_names_the_process_of_every_crash)
{
    WebView::CompositorCrashTally tally;
    EXPECT(!tally.process_named_by_every_crash().has_value());

    tally.add_crash(1);
    tally.add_crash(1);
    EXPECT_EQ(tally.process_named_by_every_crash(), 1u);
}

TEST_CASE(tally_names_nobody_when_crashes_name_different_processes)
{
    WebView::CompositorCrashTally tally;
    tally.add_crash(1);
    tally.add_crash(2);
    tally.add_crash(1);
    EXPECT(!tally.process_named_by_every_crash().has_value());

    tally.clear();
    tally.add_crash(1);
    EXPECT_EQ(tally.process_named_by_every_crash(), 1u);
}

TEST_CASE(tally_names_nobody_when_any_crash_names_nobody)
{
    WebView::CompositorCrashTally tally;
    tally.add_crash({});
    tally.add_crash(1);
    EXPECT(!tally.process_named_by_every_crash().has_value());

    tally.clear();
    tally.add_crash(1);
    tally.add_crash({});
    tally.add_crash(1);
    EXPECT(!tally.process_named_by_every_crash().has_value());
}

TEST_CASE(crashes_while_painting_on_the_gpu_switch_to_the_cpu_first)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorCrashesOverPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application<GPUPaintingApplication>());
    bool features_are_current = false;
    app->when_platform_features_are_current([&] { features_are_current = true; });
    EXPECT(Test::spin_until([&] { return features_are_current; }));
    if (!app->compositor_gpu_painting_enabled())
        return;

    app->set_compositor_stable_uptime_for_testing(AK::Duration::from_seconds(3600));
    size_t crash_count = 0;
    while (app->compositor_gpu_painting_enabled() && crash_count < maximum_crash_count) {
        ++crash_count;
        EXPECT(crash_compositor(*app, [&] { app->crash_compositor_process(); }));
    }
    EXPECT(!app->compositor_gpu_painting_enabled());
    EXPECT(crash_count >= 4);
}

TEST_CASE(page_whose_painting_keeps_crashing_the_compositor_ends_alone)
{
    if (!WebView::CrashReport::is_supported())
        return;
    Test::HeadlessTestEnvironment environment { "TestCompositorCrashesOverPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application<CrashHandlingApplication>());

    auto other_view = create_loaded_view();
    auto crashing_view = create_loaded_view();
    auto other_process = other_view->page().client().child_id();
    EXPECT_NE(crashing_view->page().client().child_id(), other_process);

    size_t crash_count = 0;
    while (!crashing_view->crash_overlay_active() && crash_count < maximum_crash_count) {
        ++crash_count;
        auto paint_and_crash = [&] { crashing_view->run_javascript("internals.crashCompositor(true); document.documentElement.style.background = `rgb(${performance.now() % 256}, 0, 0)`"_string); };
        EXPECT(crash_compositor(*app, paint_and_crash, [&] { return crashing_view->crash_overlay_active(); }));
    }
    EXPECT(crashing_view->crash_overlay_active());
    EXPECT(crash_count >= 4);

    EXPECT(Test::spin_until([&] { return app->has_compositor_process(); }));
    EXPECT(!other_view->crash_overlay_active());
    EXPECT_EQ(other_view->page().client().child_id(), other_process);
    EXPECT(can_take_screenshot(*app, *other_view));
}

TEST_CASE(crashes_are_only_blamed_on_a_process_that_each_of_them_names)
{
    if (!WebView::CrashReport::is_supported())
        return;
    Test::HeadlessTestEnvironment environment { "TestCompositorCrashesOverPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application<CrashHandlingApplication>());

    auto view = create_loaded_view();
    auto other_view = create_loaded_view();
    auto crash_over = [](auto& view) { return [&] { view->run_javascript("internals.crashCompositor()"_string); }; };
    auto const& tally = app->compositor_crash_tally();

    EXPECT(crash_compositor(*app, crash_over(view)));
    EXPECT_EQ(tally.process_named_by_every_crash(), view->page().client().child_id());
    EXPECT(crash_compositor(*app, crash_over(view)));
    EXPECT_EQ(tally.process_named_by_every_crash(), view->page().client().child_id());

    // From here on, each crash starts the count over, as after a while without one.
    app->set_compositor_stable_uptime_for_testing(AK::Duration::zero());
    EXPECT(crash_compositor(*app, [&] { app->crash_compositor_process(); }));
    EXPECT(!tally.process_named_by_every_crash().has_value());
    EXPECT(crash_compositor(*app, crash_over(view)));
    EXPECT_EQ(tally.process_named_by_every_crash(), view->page().client().child_id());

    app->set_compositor_stable_uptime_for_testing(AK::Duration::from_seconds(3600));
    EXPECT(crash_compositor(*app, crash_over(other_view)));
    EXPECT(!tally.process_named_by_every_crash().has_value());

    EXPECT(!view->crash_overlay_active());
    EXPECT(!other_view->crash_overlay_active());
    EXPECT(can_take_screenshot(*app, *view));
    EXPECT(can_take_screenshot(*app, *other_view));
}

TEST_CASE(frame_of_another_process_that_keeps_crashing_the_compositor_ends_alone)
{
    if (!WebView::CrashReport::is_supported())
        return;
    Test::HeadlessTestEnvironment environment { "TestCompositorCrashesOverPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application<CrashHandlingApplication>());
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = R"html(<!DOCTYPE html>
        <script>
            onmessage = () => {
                internals.crashCompositor(true);
                document.documentElement.style.background = `rgb(0, ${performance.now() % 256}, 0)`;
            };
        </script>)html"sv }; } };

    auto view = create_loaded_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->run_javascript(MUST(String::formatted(R"js(
        const frame = document.createElement("iframe");
        frame.onload = () => (document.title = "loaded");
        frame.src = "{}";
        document.body.append(frame);
    )js",
        server.url("127.0.0.1"sv, "/"sv))));
    EXPECT(Test::spin_until([&] { return title == "loaded"sv; }));

    auto& traversable = view->traversable();
    EXPECT_EQ(traversable.children().size(), 1u);
    auto frame_process = traversable.children().first()->active_document().host()->client().child_id();
    auto page_process = view->page().client().child_id();
    EXPECT_NE(frame_process, page_process);

    auto const& tally = app->compositor_crash_tally();
    auto crash_over_page = [&] { view->run_javascript("internals.crashCompositor(true); document.documentElement.style.background = `rgb(0, 0, ${performance.now() % 256})`"_string); };
    auto crash_over_frame = [&] { view->run_javascript("frame.contentWindow.postMessage('', '*')"_string); };
    auto frame_process_is_open = [&] {
        bool is_open = false;
        WebView::WebContentClient::for_each_client([&](WebView::WebContentClient& client) {
            is_open |= client.child_id() == frame_process && client.is_open();
            return IterationDecision::Continue;
        });
        return is_open;
    };

    // Each crash starts the count over, so that the tally only holds the last one.
    app->set_compositor_stable_uptime_for_testing(AK::Duration::zero());
    EXPECT(crash_compositor(*app, crash_over_frame));
    EXPECT_EQ(tally.process_named_by_every_crash(), frame_process);
    EXPECT(can_take_screenshot(*app, *view));
    EXPECT(crash_compositor(*app, crash_over_page));
    EXPECT_EQ(tally.process_named_by_every_crash(), page_process);
    EXPECT(crash_compositor(*app, crash_over_frame));
    EXPECT_EQ(tally.process_named_by_every_crash(), frame_process);

    app->set_compositor_stable_uptime_for_testing(AK::Duration::from_seconds(3600));
    for (size_t crash_count = 1; frame_process_is_open() && crash_count < maximum_crash_count; ++crash_count)
        EXPECT(crash_compositor(*app, crash_over_frame, [&] { return !frame_process_is_open(); }));
    EXPECT(!frame_process_is_open());

    EXPECT(Test::spin_until([&] { return app->has_compositor_process(); }));
    EXPECT(!view->crash_overlay_active());
    EXPECT_EQ(view->page().client().child_id(), page_process);
    EXPECT(can_take_screenshot(*app, *view));
}
