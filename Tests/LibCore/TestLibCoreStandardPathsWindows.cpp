/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/LexicalPath.h>
#include <AK/ScopeGuard.h>
#include <LibCore/StandardPaths.h>
#include <LibTest/TestCase.h>
#include <wchar.h>

#include <AK/Windows.h>
#include <knownfolders.h>
#include <objbase.h>
#include <shlobj.h>

static void check_known_folder(REFKNOWNFOLDERID id, ByteString const& directory, StringView fallback)
{
    PWSTR path = nullptr;
    auto result = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, nullptr, &path);
    ScopeGuard free_path = [&] { CoTaskMemFree(path); };
    if (FAILED(result) || !path || !*path) {
        EXPECT(directory == LexicalPath::join(Core::StandardPaths::home_directory(), fallback).string());
        return;
    }

    auto wide_directory = TRY_OR_FAIL(to_wide_string(directory));
    if (wcslen(path) == 2 && path[1] == ':')
        EXPECT(directory.length() == 3 && wide_directory[0] == path[0] && directory.ends_with(":\\"sv));
    else
        EXPECT(wcscmp(wide_directory.data(), path) == 0);
    EXPECT(LexicalPath { directory }.is_absolute());
    auto file = LexicalPath::join(directory, "file.bin"sv);
    EXPECT(file.dirname() == directory);
}

TEST_CASE(windows_known_folders)
{
    using Core::StandardPaths;
    check_known_folder(FOLDERID_Desktop, StandardPaths::desktop_directory(), "Desktop"sv);
    check_known_folder(FOLDERID_Documents, StandardPaths::documents_directory(), "Documents"sv);
    check_known_folder(FOLDERID_Downloads, StandardPaths::downloads_directory(), "Downloads"sv);
    check_known_folder(FOLDERID_Music, StandardPaths::music_directory(), "Music"sv);
    check_known_folder(FOLDERID_Pictures, StandardPaths::pictures_directory(), "Pictures"sv);
    check_known_folder(FOLDERID_Videos, StandardPaths::videos_directory(), "Videos"sv);
}

TEST_CASE(downloads_on_a_network_share_or_at_a_drive_root)
{
    LexicalPath share { R"(\\server\share)" };
    EXPECT(share.is_absolute());
    EXPECT(share.is_root());
    EXPECT_EQ(share.parent().string(), share.string());
    EXPECT(!LexicalPath::relative_path(R"(\\server\other\file.bin)"sv, share.string()).has_value());
    EXPECT_EQ(LexicalPath::relative_path("//server/share/file.bin"sv, share.string()), "file.bin"sv);
    auto file = LexicalPath::join(share.string(), "Downloads"sv, "file.bin"sv);
    EXPECT_EQ(file.string(), R"(\\server\share\Downloads\file.bin)"sv);
    EXPECT_EQ(file.dirname(), R"(\\server\share\Downloads)"sv);
    EXPECT_EQ(file.basename(), "file.bin"sv);
    EXPECT_EQ(LexicalPath::canonicalized_path("//server/share/Downloads/../file.bin"), R"(\\server\share\file.bin)"sv);
    EXPECT_EQ(LexicalPath::absolute_path("C:\\work"sv, "//server/share/file.bin"sv), R"(\\server\share\file.bin)"sv);

    auto at_root = LexicalPath::join("D:\\"sv, "file.bin"sv);
    EXPECT_EQ(at_root.string(), "D:\\file.bin"sv);
    EXPECT_EQ(at_root.dirname(), "D:\\"sv);

    auto localized = LexicalPath::join("D:\\"sv, "Téléchargements"sv, "file.bin"sv);
    EXPECT_EQ(localized.dirname(), "D:\\Téléchargements"sv);
}
