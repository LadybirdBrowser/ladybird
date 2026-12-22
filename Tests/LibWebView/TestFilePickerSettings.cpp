/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibCore/Directory.h>
#include <LibCore/StandardPaths.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Settings.h>

using WebView::IsPrivate;
using WebView::Settings;

TEST_CASE(open_directory_survives_a_hub_settings_update)
{
    Test::TemporaryDirectory profile { "TestFilePickerSettings"sv };
    auto path = profile.path().append("Settings.json"sv).string();
    auto hub = Settings::create(path);
    auto ui = Settings::create_from_json(hub.serialize_json());
    ui.on_persist = [&](JsonValue const& json) {
        hub.replace_with_json(json, Settings::PersistChange::Yes);
    };
    ui.set_last_open_directory(profile.path().string(), IsPrivate::No);

    auto restored = Settings::create(path);
    EXPECT_EQ(restored.last_open_directory(IsPrivate::No), profile.path().string());
    EXPECT(!restored.serialize_json(Settings::SerializationTarget::SettingsUI).as_object().has("lastOpenDirectory"sv));
}

TEST_CASE(picking_the_same_directory_retries_a_failed_save_only)
{
    Test::TemporaryDirectory profile { "TestFilePickerSettings"sv };
    auto path = profile.path().append("Settings.json"sv).string();
    auto settings = Settings::create(path);
    TRY_OR_FAIL(Core::Directory::create(path, Core::Directory::CreateDirectories::Yes));
    settings.set_last_open_directory(profile.path().string(), IsPrivate::No);
    EXPECT(settings.last_save_failed());

    TRY_OR_FAIL(FileSystem::remove_directory(path));
    settings.set_last_open_directory(profile.path().string(), IsPrivate::No);
    EXPECT(!settings.last_save_failed());
    EXPECT_EQ(Settings::create(path).last_open_directory(IsPrivate::No), profile.path().string());

    settings.on_persist = [](auto const&) { FAIL("Unexpected write for an unchanged directory"); };
    settings.set_last_open_directory(profile.path().string(), IsPrivate::No);
}

TEST_CASE(private_open_directory_survives_settings_updates_until_the_session_ends)
{
    Test::TemporaryDirectory normal { "Normal"sv };
    Test::TemporaryDirectory other { "Other"sv };
    Test::TemporaryDirectory private_directory { "Private"sv };
    auto settings = Settings::create_from_json(JsonObject {});
    EXPECT_EQ(settings.last_open_directory(IsPrivate::No), Core::StandardPaths::home_directory());
    settings.set_last_open_directory(normal.path().string(), IsPrivate::No);
    EXPECT_EQ(settings.last_open_directory(IsPrivate::Yes), normal.path().string());

    size_t writes = 0;
    settings.on_persist = [&](auto const&) { ++writes; };
    settings.set_last_open_directory(private_directory.path().string(), IsPrivate::Yes);
    EXPECT_EQ(writes, 0u);
    EXPECT_EQ(settings.last_open_directory(IsPrivate::No), normal.path().string());
    EXPECT_EQ(settings.last_open_directory(IsPrivate::Yes), private_directory.path().string());

    auto hub = Settings::create_from_json(settings.serialize_json());
    EXPECT_EQ(hub.last_open_directory(IsPrivate::Yes), normal.path().string());
    hub.set_last_open_directory(other.path().string(), IsPrivate::No);
    settings.replace_with_json(hub.serialize_json(), Settings::PersistChange::No);
    EXPECT_EQ(settings.last_open_directory(IsPrivate::Yes), private_directory.path().string());
    settings.forget_private_host_settings();
    EXPECT_EQ(settings.last_open_directory(IsPrivate::Yes), other.path().string());

    settings.set_last_open_directory(other.path().string(), IsPrivate::Yes);
    settings.set_last_open_directory(normal.path().string(), IsPrivate::No);
    EXPECT_EQ(settings.last_open_directory(IsPrivate::Yes), other.path().string());
}

TEST_CASE(open_directory_falls_back_to_home_for_a_missing_directory_or_a_file)
{
    Test::TemporaryDirectory profile { "Profile"sv };
    auto path = profile.path().append("Settings.json"sv).string();
    auto settings = Settings::create(path);
    {
        Test::TemporaryDirectory selected { "Selected"sv };
        settings.set_last_open_directory(selected.path().string(), IsPrivate::No);
        EXPECT_EQ(settings.last_open_directory(IsPrivate::No), selected.path().string());
    }
    EXPECT_EQ(settings.last_open_directory(IsPrivate::No), Core::StandardPaths::home_directory());
    settings.set_last_open_directory(profile.path().string(), IsPrivate::No);
    settings.set_last_open_directory(path, IsPrivate::Yes);
    EXPECT_EQ(settings.last_open_directory(IsPrivate::Yes), Core::StandardPaths::home_directory());
}
