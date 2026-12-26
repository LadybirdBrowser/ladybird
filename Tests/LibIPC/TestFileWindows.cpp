/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/File.h>
#include <LibTest/TestCase.h>

#include <AK/Windows.h>

static bool can_duplicate_with_access(HANDLE handle, DWORD access)
{
    HANDLE duplicate = nullptr;
    if (!DuplicateHandle(GetCurrentProcess(), handle, GetCurrentProcess(), &duplicate, access, FALSE, 0))
        return false;
    CloseHandle(duplicate);
    return true;
}

TEST_CASE(immutable_files_can_be_read)
{
    auto file = MUST(IPC::File::create_immutable("hello"sv.bytes()));
    auto handle = MUST(file.clone()).take_handle();

    void* view = MapViewOfFile(handle.native(), FILE_MAP_READ, 0, 0, 5);
    VERIFY(view);
    EXPECT_EQ(StringView(static_cast<char const*>(view), 5), "hello"sv);
    UnmapViewOfFile(view);
}

TEST_CASE(immutable_files_cannot_be_written_to)
{
    auto handle = MUST(IPC::File::create_immutable("hello"sv.bytes())).take_handle();

    EXPECT_EQ(MapViewOfFile(handle.native(), FILE_MAP_WRITE, 0, 0, 5), nullptr);
    EXPECT(can_duplicate_with_access(handle.native(), FILE_MAP_READ));
    EXPECT(!can_duplicate_with_access(handle.native(), FILE_MAP_WRITE));
    EXPECT(!can_duplicate_with_access(handle.native(), WRITE_DAC));
}

TEST_CASE(empty_immutable_files)
{
    auto handle = MUST(IPC::File::create_immutable({})).take_handle();
    EXPECT(!can_duplicate_with_access(handle.native(), FILE_MAP_WRITE));
}
