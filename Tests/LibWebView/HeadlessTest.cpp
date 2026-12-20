/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/Random.h>
#include <LibCore/Directory.h>
#include <LibCore/Environment.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibCore/ThreadEventQueue.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGamepad/SDLGamepadSource.h>
#include <LibWebView/GamepadManager.h>
#include <errno.h>
#include <time.h>
#include <unistd.h>

namespace Test {

HeadlessApplication::HeadlessApplication(Optional<ByteString> ladybird_binary_path)
    : WebView::Application(move(ladybird_binary_path))
{
    WebView::GamepadManager::the().set_source(make<Gamepad::SDLGamepadSource>(Gamepad::IgnoreSystemGamepads::Yes));
}

void HeadlessApplication::create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options)
{
    browser_options.headless_mode = WebView::HeadlessMode::Test;
    browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
    web_content_options.is_test_mode = WebView::IsTestMode::Yes;
}

HeadlessTestEnvironment::HeadlessTestEnvironment(StringView name, unsigned timeout_seconds)
    : m_directory(ByteString::formatted("{}/Ladybird-{}-{}", Core::StandardPaths::tempfile_directory(), name, generate_random_uuid()))
{
    // Each source suite runs in a fresh process. Keep its deadline even if its event loop stops making progress.
    alarm(timeout_seconds);

    // NB: Other threads can post through the previous test's event loop until it's destroyed, which comes after its
    //     events are discarded. Those posts are for its application, which is gone, too.
    Core::ThreadEventQueue::current().discard_pending_events();

    MUST(Core::Directory::create(m_directory, Core::Directory::CreateDirectories::Yes));
    // NB: The browser and its helpers keep their settings, profiles and caches in the test's directory, so that no test
    //     reads or writes the profile of the user, such as the extensions installed there.
    for (auto name : { "XDG_CONFIG_HOME"sv, "XDG_DATA_HOME"sv, "XDG_CACHE_HOME"sv, "APPDATA"sv, "LOCALAPPDATA"sv })
        MUST(Core::Environment::set(name, m_directory, Core::Environment::Overwrite::Yes));

    tzset();
    if (auto result = Core::System::set_resource_limits(RLIMIT_NOFILE, 65536); result.is_error())
        warnln("Unable to increase open file limit: {}", result.error());
}

HeadlessTestEnvironment::~HeadlessTestEnvironment()
{
    // NB: The queue outlives the test's event loop, for the rest of the process, since other threads may still post to
    //     it. Its events are dropped, as they're for the test's application, which is gone.
    Core::ThreadEventQueue::current().discard_pending_events();
    // NB: Helper processes that are still exiting may remove their own files from the directory as it is removed, which
    //     ends that removal early, so it is tried again.
    for (int attempt = 1;; ++attempt) {
        auto result = FileSystem::remove(m_directory, FileSystem::RecursionMode::Allowed);
        if (!result.is_error() || !FileSystem::exists(m_directory))
            break;
        if (attempt == 10 || result.error().code() != ENOENT)
            MUST(move(result));
    }
    alarm(0);
}

Optional<ByteString> HeadlessTestEnvironment::ladybird_binary_path()
{
#if defined(LADYBIRD_BINARY_PATH)
    return LADYBIRD_BINARY_PATH;
#else
    return {};
#endif
}

}
