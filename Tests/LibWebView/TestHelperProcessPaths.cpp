/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/WebView/Utilities.h>

#if defined(AK_OS_LINUX)
#    include "HeadlessTest.h"
#    include <AK/LexicalPath.h>
#    include <AK/ScopeGuard.h>
#    include <LibCore/File.h>
#    include <LibCore/System.h>
#    include <LibGfx/SystemTheme.h>
#    include <LibWebView/HeadlessWebView.h>
#endif

// On macOS, the helpers are in the app bundle, which this test isn't a part of. Elsewhere, the build puts them where
// the browser looks for them from its own directory, which is this test's directory too.
#if !defined(AK_OS_MACOS)
TEST_CASE(each_helper_process_is_at_one_of_its_paths)
{
    for (auto process_name : { "ladybird-gpu"sv, "ladybird-image"sv, "ladybird-net"sv, "ladybird-probe"sv, "ladybird-render"sv }) {
        auto paths = TRY_OR_FAIL(WebView::get_paths_for_helper_process(process_name));
        if (!any_of(paths, [](auto const& path) { return FileSystem::exists(path); }))
            FAIL(ByteString::formatted("No file at any path for {}: {}", process_name, paths));
    }
}
#endif

#if defined(AK_OS_LINUX)
enum class RendererAtStartup {
    Present,
    Missing,
    ShellWrapper,
};

static void check_renderer_launch(RendererAtStartup renderer_at_startup)
{
    Test::HeadlessTestEnvironment environment { "TestHelperProcessPaths"sv };
    for (auto name : { "ladybird-gpu"sv, "ladybird-net"sv, "ladybird-probe"sv, "ladybird-render"sv }) {
        for (auto const& path : TRY_OR_FAIL(WebView::get_paths_for_helper_process(name))) {
            if (!FileSystem::exists(path))
                continue;
            TRY_OR_FAIL(Core::System::symlink(path, LexicalPath::join(environment.directory(), name).string()));
            break;
        }
    }
    auto renderer = LexicalPath::join(environment.directory(), "ladybird-render"sv).string();
    auto binary = ByteString::formatted("{}.bin", renderer);
    if (renderer_at_startup != RendererAtStartup::Present)
        TRY_OR_FAIL(Core::System::rename(renderer, binary));
    if (renderer_at_startup == RendererAtStartup::ShellWrapper) {
        auto wrapper = TRY_OR_FAIL(Core::File::open(renderer, Core::File::OpenMode::Write, 0700));
        TRY_OR_FAIL(wrapper->write_until_depleted("#!/bin/sh\nexec \"$0.bin\" \"$@\"\n"sv.bytes()));
    }

    WebView::set_helper_process_directory_for_testing(environment.directory());
    ScopeGuard restore_directory = [] { WebView::set_helper_process_directory_for_testing({}); };
    auto app = TRY_OR_FAIL(environment.create_application());
    if (renderer_at_startup == RendererAtStartup::Present) {
        TRY_OR_FAIL(Core::System::unlink(renderer));
        auto missing = LexicalPath::join(environment.directory(), "missing"sv);
        WebView::set_helper_process_directory_for_testing(missing.string());
    } else if (renderer_at_startup == RendererAtStartup::Missing) {
        TRY_OR_FAIL(Core::System::rename(binary, renderer));
    }

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = TRY_OR_FAIL(WebView::HeadlessWebView::try_create(theme, { 800, 600 }, WebView::IsPrivate::Yes));
    bool loaded = false;
    view->on_load_finish = [&](auto const&) { loaded = true; };
    Core::EventLoop::current().spin_until([&] { return loaded; });
    EXPECT(view->page().is_open());
}

TEST_CASE(a_new_tab_can_launch_its_renderer_after_an_update)
{
    check_renderer_launch(RendererAtStartup::Present);
}

TEST_CASE(a_renderer_missing_at_startup_is_found_at_launch)
{
    check_renderer_launch(RendererAtStartup::Missing);
}

TEST_CASE(a_renderer_with_a_shell_wrapper_launches_by_path)
{
    check_renderer_launch(RendererAtStartup::ShellWrapper);
}
#endif
