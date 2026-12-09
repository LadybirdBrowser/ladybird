/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>
#include <LibWebView/Application.h>
#include <LibWebView/ProcessManager.h>
#include <LibWebView/Utilities.h>
#include <signal.h>

TEST_CASE(a_compositor_that_cannot_be_relaunched_at_once_is_relaunched_later)
{
    Test::HeadlessTestEnvironment environment { "TestCompositorRelaunchFailure"sv };

    auto app = TRY_OR_FAIL(environment.create_application());
    Core::EventLoop::current().spin_until([&] { return app->has_compositor_process(); });
    auto generation = app->compositor_generation();
    auto restart_count = app->compositor_restart_count();

    // With no helper binaries where the Hub looks for them, the replacement can't be launched.
    WebView::set_helper_process_directory_for_testing(LexicalPath::join(environment.directory(), "no-helpers"sv).string());

    WebView::Application::process_manager().for_each_process([](WebView::Process& process) {
        if (process.type() == WebView::ProcessType::Compositor)
            MUST(Core::System::kill(process.pid(), SIGKILL));
    });
    // The crash counts once, and the launch that failed counts again when it's tried again.
    Core::EventLoop::current().spin_until([&] { return app->compositor_restart_count() >= restart_count + 2; });

    WebView::set_helper_process_directory_for_testing({});
    Core::EventLoop::current().spin_until([&] { return app->has_compositor_process(); });
    EXPECT(app->compositor_generation() > generation);
}
