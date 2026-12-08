/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TestCase.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Settings.h>

TEST_CASE(force_dark_choices_survive_default_changes_and_restart)
{
    auto path = LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("test-force-dark-{}.json", Core::System::getpid())).string();
    if (FileSystem::exists(path))
        MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed));
    {
        auto settings = WebView::Settings::create(path);
        EXPECT(!settings.force_dark_for_host("example.com"sv));
        settings.set_force_dark_for_host("example.com"_string, false);
        settings.set_force_dark_for_host("other.example"_string, true);
        settings.set_force_dark_for_host(String {}, true);
        EXPECT_EQ(settings.content_settings().force_dark_per_host.size(), 2u);
        auto content = settings.content_settings();
        content.enable_force_dark = true;
        settings.set_content_settings(move(content));
        EXPECT(!settings.force_dark_for_host("example.com"sv));
        EXPECT(settings.force_dark_for_host("other.example"sv));
        EXPECT(settings.force_dark_for_host("sub.example.com"sv));
        EXPECT(settings.force_dark_for_host({}));
    }
    {
        auto settings = WebView::Settings::create(path);
        EXPECT(!settings.force_dark_for_host("example.com"sv));
        EXPECT(settings.force_dark_for_host("other.example"sv));
        settings.reset_host_setting(WebView::HostSetting::ForceDark, "example.com"sv);
        EXPECT(settings.force_dark_for_host("example.com"sv));
        EXPECT_EQ(settings.content_settings().force_dark_per_host.size(), 1u);
    }
    auto settings = WebView::Settings::create(path);
    EXPECT(settings.force_dark_for_host("example.com"sv));
    EXPECT_EQ(settings.content_settings().force_dark_per_host.size(), 1u);
    MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed));
}

TEST_CASE(force_dark_ignores_invalid_saved_choices)
{
    auto json = MUST(JsonValue::from_string(R"({"enableForceDark":true,"forceDarkPerHost":{"on.example":true,"off.example":false,"string.example":"false","number.example":1,"null.example":null,"":false}})"sv));
    auto content = WebView::Settings::parse_content_settings(json);
    EXPECT(content.enable_force_dark);
    EXPECT_EQ(content.force_dark_per_host.size(), 2u);
    EXPECT_EQ(content.force_dark_per_host.get("on.example"sv), true);
    EXPECT_EQ(content.force_dark_per_host.get("off.example"sv), false);
}

TEST_CASE(force_dark_notifies_only_when_a_choice_changes)
{
    auto path = LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("test-force-dark-observer-{}.json", Core::System::getpid())).string();
    if (FileSystem::exists(path))
        MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed));
    auto settings = WebView::Settings::create(path);
    struct Observer : WebView::SettingsObserver {
        explicit Observer(WebView::Settings& settings)
            : SettingsObserver(settings)
        {
        }
        virtual void content_settings_changed() override { ++changes; }
        size_t changes { 0 };
    } observer(settings);
    settings.set_force_dark_for_host("example.com"_string, false);
    EXPECT_EQ(observer.changes, 1u);
    settings.set_force_dark_for_host("example.com"_string, false);
    settings.set_force_dark_for_host({}, true);
    settings.reset_host_setting(WebView::HostSetting::ForceDark, "missing.example"sv);
    EXPECT_EQ(observer.changes, 1u);
    settings.set_force_dark_for_host("example.com"_string, true);
    settings.reset_host_setting(WebView::HostSetting::ForceDark, "example.com"sv);
    EXPECT_EQ(observer.changes, 3u);
    MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed));
}

TEST_CASE(force_dark_choices_of_private_windows_stay_in_memory)
{
    auto path = LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("test-force-dark-private-{}.json", Core::System::getpid())).string();
    if (FileSystem::exists(path))
        MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed));
    {
        auto settings = WebView::Settings::create(path);
        settings.set_force_dark_for_host("saved.example"_string, true);
        settings.set_force_dark_for_host("saved.example"_string, false, WebView::IsPrivate::Yes);
        settings.set_force_dark_for_host("private.example"_string, true, WebView::IsPrivate::Yes);

        EXPECT(settings.force_dark_for_host("saved.example"sv));
        EXPECT(!settings.force_dark_for_host("private.example"sv));
        EXPECT(!settings.force_dark_for_host("saved.example"sv, WebView::IsPrivate::Yes));
        EXPECT(settings.force_dark_for_host("private.example"sv, WebView::IsPrivate::Yes));
        EXPECT_EQ(settings.force_dark_per_host(WebView::IsPrivate::No).size(), 1u);
        auto private_per_host = settings.force_dark_per_host(WebView::IsPrivate::Yes);
        EXPECT_EQ(private_per_host.size(), 2u);
        EXPECT_EQ(private_per_host.get("saved.example"sv), false);

        settings.reset_private_force_dark_for_host("saved.example"sv);
        EXPECT(settings.force_dark_for_host("saved.example"sv, WebView::IsPrivate::Yes));
        settings.forget_private_host_settings();
        EXPECT(!settings.force_dark_for_host("private.example"sv, WebView::IsPrivate::Yes));

        settings.set_force_dark_for_host("private.example"_string, true, WebView::IsPrivate::Yes);
    }
    auto settings = WebView::Settings::create(path);
    EXPECT(!settings.force_dark_for_host("private.example"sv, WebView::IsPrivate::Yes));
    EXPECT_EQ(settings.content_settings().force_dark_per_host.size(), 1u);
    MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed));
}

TEST_CASE(zoom_choices_of_private_windows_stay_in_memory)
{
    auto path = LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("test-zoom-private-{}.json", Core::System::getpid())).string();
    if (FileSystem::exists(path))
        MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed));
    {
        auto settings = WebView::Settings::create(path);
        struct Observer : WebView::SettingsObserver {
            explicit Observer(WebView::Settings& settings)
                : SettingsObserver(settings)
            {
            }
            virtual void content_settings_changed() override { ++changes; }
            size_t changes { 0 };
        } observer(settings);

        settings.set_zoom_for_host("saved.example"_string, 1.5);
        settings.set_zoom_for_host("saved.example"_string, 1.0, WebView::IsPrivate::Yes);
        settings.set_zoom_for_host("private.example"_string, 2.0, WebView::IsPrivate::Yes);
        EXPECT_EQ(observer.changes, 3u);

        EXPECT_EQ(settings.zoom_for_host("saved.example"sv), 1.5);
        EXPECT_EQ(settings.zoom_for_host("private.example"sv), 1.0);
        EXPECT_EQ(settings.zoom_for_host("saved.example"sv, WebView::IsPrivate::Yes), 1.0);
        EXPECT_EQ(settings.zoom_for_host("private.example"sv, WebView::IsPrivate::Yes), 2.0);
        EXPECT_EQ(settings.zoom_for_host("other.example"sv, WebView::IsPrivate::Yes), 1.0);

        settings.forget_private_host_settings();
        EXPECT_EQ(observer.changes, 3u);
        EXPECT_EQ(settings.zoom_for_host("saved.example"sv, WebView::IsPrivate::Yes), 1.5);
        EXPECT_EQ(settings.zoom_for_host("private.example"sv, WebView::IsPrivate::Yes), 1.0);
    }
    auto settings = WebView::Settings::create(path);
    EXPECT_EQ(settings.content_settings().zoom_per_host.size(), 1u);
    MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed));
}

TEST_CASE(private_force_dark_choices_reach_the_other_settings_copy)
{
    auto ui_path = LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("test-force-dark-ui-{}.json", Core::System::getpid())).string();
    auto hub_path = LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("test-force-dark-hub-{}.json", Core::System::getpid())).string();
    for (auto const& path : { ui_path, hub_path }) {
        if (FileSystem::exists(path))
            MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed));
    }
    {
        auto ui = WebView::Settings::create(ui_path);
        auto hub = WebView::Settings::create(hub_path);
        ui.on_private_force_dark_change = [&](String const& host, Optional<bool> enabled) {
            if (enabled.has_value())
                hub.set_force_dark_for_host(host, *enabled, WebView::IsPrivate::Yes);
            else
                hub.reset_private_force_dark_for_host(host);
        };
        hub.on_private_host_settings_forgotten = [&] { ui.forget_private_host_settings(); };

        ui.set_force_dark_for_host("one.example"_string, true, WebView::IsPrivate::Yes);
        ui.set_force_dark_for_host("two.example"_string, true, WebView::IsPrivate::Yes);
        EXPECT(hub.force_dark_for_host("one.example"sv, WebView::IsPrivate::Yes));
        EXPECT(hub.force_dark_for_host("two.example"sv, WebView::IsPrivate::Yes));

        ui.reset_private_force_dark_for_host("one.example"sv);
        EXPECT(!hub.force_dark_for_host("one.example"sv, WebView::IsPrivate::Yes));

        hub.forget_private_host_settings();
        EXPECT(!ui.force_dark_for_host("two.example"sv, WebView::IsPrivate::Yes));
        EXPECT(!ui.has_private_force_dark_for_host("two.example"sv));
    }
    for (auto const& path : { ui_path, hub_path }) {
        if (FileSystem::exists(path))
            MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed));
    }
}
