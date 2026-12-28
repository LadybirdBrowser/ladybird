/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/File.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibWebView/UpdateCheck.h>

TEST_CASE(a_downloaded_artifact_matches_its_release)
{
    static constexpr auto sha256_of_abc = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"sv;
    Test::TemporaryDirectory directory { "update-check"sv };
    auto path = directory.path().append("artifact"sv).string();
    MUST(MUST(Core::File::open(path, Core::File::OpenMode::Write))->write_until_depleted("abc"sv.bytes()));

    EXPECT(!WebView::check_downloaded_artifact(path, 3, sha256_of_abc).is_error());
    EXPECT(WebView::check_downloaded_artifact(path, 4, sha256_of_abc).is_error());
    EXPECT(WebView::check_downloaded_artifact(path, 3, "abababababababababababababababababababababababababababababababab"sv).is_error());
    EXPECT(WebView::check_downloaded_artifact(directory.path().append("missing"sv).string(), 3, sha256_of_abc).is_error());
}

TEST_CASE(an_appimage_without_a_valid_attestation_is_refused)
{
    Test::TemporaryDirectory directory { "update-check"sv };
    auto path = directory.path().append("ladybird.AppImage"sv).string();
    auto attestation = WebView::attestation_path(path);
    MUST(MUST(Core::File::open(path, Core::File::OpenMode::Write))->write_until_depleted("abc"sv.bytes()));

    EXPECT(WebView::check_appimage(path, attestation, "1.2.3"sv).is_error());
    MUST(MUST(Core::File::open(attestation, Core::File::OpenMode::Write))->write_until_depleted("{}"sv.bytes()));
    EXPECT(WebView::check_appimage(path, attestation, "1.2.3"sv).is_error());
}

TEST_CASE(only_old_artifacts_are_removed)
{
    Test::TemporaryDirectory directory { "update-check"sv };
    auto path = directory.path().append("artifact"sv).string();
    MUST(MUST(Core::File::open(path, Core::File::OpenMode::Write))->write_until_depleted("abc"sv.bytes()));

    auto now = UnixDateTime::now();
    WebView::remove_old_artifacts(directory.path().string(), now + AK::Duration::from_seconds(60 * 60));
    EXPECT(FileSystem::exists(path));
    WebView::remove_old_artifacts(directory.path().string(), now + AK::Duration::from_seconds(48 * 60 * 60));
    EXPECT(!FileSystem::exists(path));
}

TEST_CASE(a_check_is_due_once_the_interval_has_passed)
{
    auto interval = AK::Duration::from_seconds(4 * 60 * 60);
    auto now = UnixDateTime::from_seconds_since_epoch(1'800'000'000);

    EXPECT_EQ(WebView::time_until_next_update_check(UnixDateTime::epoch(), now, interval), AK::Duration::zero());
    EXPECT_EQ(WebView::time_until_next_update_check(now - AK::Duration::from_seconds(60 * 60), now, interval), AK::Duration::from_seconds(3 * 60 * 60));
    EXPECT_EQ(WebView::time_until_next_update_check(now - interval, now, interval), AK::Duration::zero());

    // A last check in the future means that the clock was turned back since.
    EXPECT_EQ(WebView::time_until_next_update_check(now + AK::Duration::from_seconds(60), now, interval), AK::Duration::zero());
}

TEST_CASE(the_release_page_is_the_tag_on_github)
{
    EXPECT_EQ(WebView::release_page_url("2026.46.2"sv), "https://github.com/LadybirdBrowser/ladybird/releases/tag/2026.46.2"sv);
}
