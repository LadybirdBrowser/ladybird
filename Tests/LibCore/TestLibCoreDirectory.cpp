/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/LexicalPath.h>
#include <AK/QuickSort.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TestCase.h>

#ifndef AK_OS_WINDOWS
#    include <stdlib.h>
#    include <sys/stat.h>
#endif

// NB: Each test root is a new directory that only this user can enter, so that nobody can plant links in it beforehand.
static ByteString create_test_root()
{
#ifdef AK_OS_WINDOWS
    // NB: The temp directory of Windows belongs to the user already.
    auto root = LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("test-libcore-directory-{}", Core::System::getpid())).string();
    MUST(Core::Directory::create(LexicalPath { root }, Core::Directory::CreateDirectories::Yes));
    return root;
#else
    auto root_template = LexicalPath::join(Core::StandardPaths::tempfile_directory(), "test-libcore-directory-XXXXXX"sv).string();
    Vector<char> root;
    root.append(root_template.characters(), root_template.length() + 1);
    VERIFY(mkdtemp(root.data()));
    return root.data();
#endif
}

TEST_CASE(directory_open_and_stat)
{
    constexpr auto text = "Hello from Core::Directory!"sv;
    auto directory_path = create_test_root();

    {
        auto directory = TRY_OR_FAIL(Core::Directory::create(LexicalPath { directory_path }, Core::Directory::CreateDirectories::No));

        {
            auto file = TRY_OR_FAIL(directory.open("test-file.txt"sv, Core::File::OpenMode::Write));
            TRY_OR_FAIL(file->write_until_depleted(text.bytes()));
        }

        {
            auto file = TRY_OR_FAIL(directory.open("test-file.txt"sv, Core::File::OpenMode::Read));
            auto contents = TRY_OR_FAIL(file->read_until_eof());
            EXPECT_EQ(StringView { contents.bytes() }, text);
        }

        auto file_stat = TRY_OR_FAIL(directory.stat("test-file.txt"sv));
        EXPECT(S_ISREG(file_stat.st_mode));
        EXPECT_EQ(static_cast<size_t>(file_stat.st_size), text.length());

        auto directory_stat = TRY_OR_FAIL(directory.stat());
        EXPECT(S_ISDIR(directory_stat.st_mode));

        EXPECT(directory.stat("nonexistent-file.txt"sv).is_error());
        EXPECT(directory.open("nonexistent-file.txt"sv, Core::File::OpenMode::Read).is_error());

#ifndef AK_OS_WINDOWS
        auto private_file = TRY_OR_FAIL(directory.open("private-file.txt"sv, Core::File::OpenMode::Write, 0600));
        auto private_file_stat = TRY_OR_FAIL(private_file->stat());
        EXPECT_EQ(private_file_stat.st_mode & 0777u, 0600u);

        auto link_path = directory.path().append("test-file-link.txt"sv);
        TRY_OR_FAIL(Core::System::symlink("test-file.txt"sv, link_path.string()));
        EXPECT(directory.open("test-file-link.txt"sv, Core::File::OpenMode::Write | Core::File::OpenMode::NoFollow).is_error());

        auto file = TRY_OR_FAIL(directory.open("test-file.txt"sv, Core::File::OpenMode::ReadWrite | Core::File::OpenMode::NoFollow));
        auto contents = TRY_OR_FAIL(file->read_until_eof());
        EXPECT_EQ(StringView { contents.bytes() }, text);
#endif
    }

    TRY_OR_FAIL(FileSystem::remove(directory_path, FileSystem::RecursionMode::Allowed));
}

#ifndef AK_OS_WINDOWS
static void create_file(ByteString const& path)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write));
    MUST(file->write_until_depleted("marker"sv.bytes()));
}

static bool path_exists_without_following_links(ByteString const& path)
{
    return !Core::System::lstat(path).is_error();
}

TEST_CASE(remove_does_not_follow_links_inside_the_tree)
{
    auto root = create_test_root();
    auto outside = ByteString::formatted("{}/outside", root);
    auto tree = ByteString::formatted("{}/tree", root);
    MUST(Core::Directory::create(LexicalPath { ByteString::formatted("{}/directory", outside) }, Core::Directory::CreateDirectories::Yes));
    create_file(ByteString::formatted("{}/file", outside));
    create_file(ByteString::formatted("{}/directory/file", outside));

    MUST(Core::Directory::create(LexicalPath { ByteString::formatted("{}/sub", tree) }, Core::Directory::CreateDirectories::Yes));
    create_file(ByteString::formatted("{}/sub/file", tree));
    MUST(Core::System::symlink(outside, ByteString::formatted("{}/sub/directory-link", tree)));
    MUST(Core::System::symlink(ByteString::formatted("{}/file", outside), ByteString::formatted("{}/file-link", tree)));
    MUST(Core::System::symlink(ByteString::formatted("{}/missing", root), ByteString::formatted("{}/dangling-link", tree)));

    TRY_OR_FAIL(FileSystem::remove(tree, FileSystem::RecursionMode::Allowed));

    EXPECT(!path_exists_without_following_links(tree));
    EXPECT(FileSystem::is_regular_file(ByteString::formatted("{}/file", outside)));
    EXPECT(FileSystem::is_regular_file(ByteString::formatted("{}/directory/file", outside)));

    TRY_OR_FAIL(FileSystem::remove(root, FileSystem::RecursionMode::Allowed));
}

TEST_CASE(remove_of_a_link_to_a_directory_removes_only_the_link)
{
    auto root = create_test_root();
    auto outside = ByteString::formatted("{}/outside", root);
    auto link = ByteString::formatted("{}/link", root);
    MUST(Core::Directory::create(LexicalPath { outside }, Core::Directory::CreateDirectories::Yes));
    create_file(ByteString::formatted("{}/file", outside));
    MUST(Core::System::symlink(outside, link));

    TRY_OR_FAIL(FileSystem::remove(link, FileSystem::RecursionMode::Allowed));

    EXPECT(!path_exists_without_following_links(link));
    EXPECT(FileSystem::is_regular_file(ByteString::formatted("{}/file", outside)));

    TRY_OR_FAIL(FileSystem::remove(root, FileSystem::RecursionMode::Allowed));
}

TEST_CASE(remove_of_a_deep_tree)
{
    auto root = create_test_root();
    auto path = root;
    for (size_t depth = 0; depth < 32; ++depth) {
        path = ByteString::formatted("{}/level{}", path, depth);
        MUST(Core::System::mkdir(path, 0755));
        create_file(ByteString::formatted("{}/file", path));
    }

    TRY_OR_FAIL(FileSystem::remove(root, FileSystem::RecursionMode::Allowed));

    EXPECT(!path_exists_without_following_links(root));
}
TEST_CASE(remove_of_a_link_to_a_directory_with_a_trailing_slash_removes_only_the_link)
{
    auto root = create_test_root();
    auto outside = ByteString::formatted("{}/outside", root);
    auto link = ByteString::formatted("{}/link", root);
    MUST(Core::Directory::create(LexicalPath { outside }, Core::Directory::CreateDirectories::Yes));
    create_file(ByteString::formatted("{}/file", outside));
    MUST(Core::System::symlink(outside, link));

    TRY_OR_FAIL(FileSystem::remove(ByteString::formatted("{}/", link), FileSystem::RecursionMode::Allowed));

    EXPECT(!path_exists_without_following_links(link));
    EXPECT(FileSystem::is_regular_file(ByteString::formatted("{}/file", outside)));

    TRY_OR_FAIL(FileSystem::remove(root, FileSystem::RecursionMode::Allowed));
}

TEST_CASE(walk_does_not_enter_links_or_open_special_files)
{
    auto root = create_test_root();
    auto outside = ByteString::formatted("{}/outside", root);
    auto tree = ByteString::formatted("{}/tree", root);
    MUST(Core::Directory::create(LexicalPath { outside }, Core::Directory::CreateDirectories::Yes));
    create_file(ByteString::formatted("{}/outside-file", outside));
    MUST(Core::Directory::create(LexicalPath { ByteString::formatted("{}/sub", tree) }, Core::Directory::CreateDirectories::Yes));
    create_file(ByteString::formatted("{}/sub/file", tree));
    MUST(Core::System::symlink(outside, ByteString::formatted("{}/directory-link", tree)));
    MUST(Core::System::symlink(ByteString::formatted("{}/outside-file", outside), ByteString::formatted("{}/file-link", tree)));
    EXPECT_EQ(::mkfifo(ByteString::formatted("{}/fifo", tree).characters(), 0600), 0);

    Vector<ByteString> regular_files;
    Vector<ByteString> other_entries;
    TRY_OR_FAIL(FileSystem::for_each_entry_without_following_links(tree, [&](int, StringView name, struct stat const& stat) -> ErrorOr<void> {
        (S_ISREG(stat.st_mode) ? regular_files : other_entries).append(name);
        return {};
    }));
    quick_sort(other_entries);

    EXPECT_EQ(regular_files, Vector<ByteString> { "file"sv });
    EXPECT_EQ(other_entries, (Vector<ByteString> { "directory-link"sv, "fifo"sv, "file-link"sv, "sub"sv }));

    TRY_OR_FAIL(FileSystem::remove(root, FileSystem::RecursionMode::Allowed));
}

TEST_CASE(walk_that_skips_unreadable_entries_goes_on_past_them)
{
    auto root = create_test_root();
    auto tree = ByteString::formatted("{}/tree", root);
    Array names { "a"sv, "b"sv, "c"sv };

    auto walk = [&](FileSystem::UnreadableEntries unreadable_entries, bool fails) {
        MUST(Core::Directory::create(LexicalPath { tree }, Core::Directory::CreateDirectories::Yes));
        for (auto name : names)
            create_file(ByteString::formatted("{}/{}", tree, name));
        // NB: The first entry seen removes the others, so the walk finds them gone once it comes to them.
        size_t visited = 0;
        FileSystem::EntryCallback visit = [&](int, StringView name, struct stat const&) -> ErrorOr<void> {
            if (visited++ == 0) {
                for (auto other : names) {
                    if (other != name)
                        MUST(Core::System::unlink(ByteString::formatted("{}/{}", tree, other)));
                }
            }
            return {};
        };
        auto result = FileSystem::for_each_entry_without_following_links(tree, visit, unreadable_entries);
        MUST(FileSystem::remove(tree, FileSystem::RecursionMode::Allowed));
        EXPECT_EQ(result.is_error(), fails);
        EXPECT_EQ(visited, 1uz);
    };

    walk(FileSystem::UnreadableEntries::Fail, true);
    walk(FileSystem::UnreadableEntries::Skip, false);

    TRY_OR_FAIL(FileSystem::remove(root, FileSystem::RecursionMode::Allowed));
}
#endif
