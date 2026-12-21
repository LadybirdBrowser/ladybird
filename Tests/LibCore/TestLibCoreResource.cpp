/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/String.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibCore/Resource.h>
#include <LibCore/ResourceImplementationFile.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>

static void create_file(LexicalPath const& path)
{
    auto file = TRY_OR_FAIL(Core::File::open(path.string(), Core::File::OpenMode::Write));
    TRY_OR_FAIL(file->write_until_depleted("text"sv.bytes()));
}

TEST_CASE(resource_scheme_uri_stays_in_the_base_directory)
{
    Test::TemporaryDirectory directory { "TestLibCoreResource"sv };
    auto base_directory = directory.path().append("base"sv);
    TRY_OR_FAIL(Core::Directory::create(base_directory, Core::Directory::CreateDirectories::Yes));
    create_file(base_directory.append("inside.txt"sv));
    create_file(directory.path().append("outside.txt"sv));

    Core::ResourceImplementationFile implementation { base_directory.string() };

    EXPECT(!TRY_OR_FAIL(implementation.load_from_uri("resource://inside.txt"sv))->is_directory());
    EXPECT(!TRY_OR_FAIL(implementation.load_from_uri("resource://../base/inside.txt"sv))->is_directory());
    EXPECT(TRY_OR_FAIL(implementation.load_from_uri("resource://"sv))->is_directory());

    EXPECT(implementation.load_from_uri("resource://../outside.txt"sv).is_error());
    EXPECT(implementation.load_from_uri("resource://..\\outside.txt"sv).is_error());
    EXPECT(implementation.load_from_uri("resource://inside.txt/../../outside.txt"sv).is_error());
    EXPECT(implementation.load_from_uri("resource://.."sv).is_error());
}

#ifndef AK_OS_WINDOWS
TEST_CASE(resource_scheme_preserves_a_non_utf8_base_directory)
{
    Test::TemporaryDirectory directory { "TestLibCoreResource"sv };
    auto base_directory = directory.path().append("caf\xe9"sv);
    auto result = Core::Directory::create(base_directory, Core::Directory::CreateDirectories::Yes);
    if (result.is_error() && result.error().code() == EILSEQ)
        return;
    TRY_OR_FAIL(move(result));
    auto path = base_directory.append("file.txt"sv);
    create_file(path);

    Core::ResourceImplementationFile implementation { base_directory.string() };
    auto root = TRY_OR_FAIL(implementation.load_from_uri("resource://"sv));
    auto children = implementation.child_names(*root);
    EXPECT_EQ(children.size(), 1u);
    if (!children.is_empty())
        EXPECT_EQ(children.first(), "file.txt"sv);

    auto file = TRY_OR_FAIL(implementation.load_from_uri("resource://file.txt"sv));
    EXPECT_EQ(implementation.filesystem_path(*file), path.string());
    EXPECT_EQ(file->data(), "text"sv.bytes());
}

TEST_CASE(resource_walk_preserves_non_utf8_names)
{
    Test::TemporaryDirectory directory { "TestLibCoreResource"sv };
    auto subdirectory = directory.path().append("caf\xe9"sv);
    auto result = Core::Directory::create(subdirectory, Core::Directory::CreateDirectories::Yes);
    if (result.is_error() && result.error().code() == EILSEQ)
        return;
    TRY_OR_FAIL(move(result));
    auto path = subdirectory.append("file\xff.txt"sv);
    create_file(path);

    auto root = TRY_OR_FAIL(Core::Resource::load_from_uri(ByteString::formatted("file://{}", directory.path().string())));
    auto children = root->children();
    EXPECT_EQ(children.size(), 1u);
    if (!children.is_empty())
        EXPECT_EQ(children.first(), "caf\xe9"sv);

    size_t files = 0;
    root->for_each_descendant_file([&](Core::Resource& file) {
        ++files;
        EXPECT_EQ(file.filename(), "file\xff.txt"sv);
        EXPECT_EQ(file.filesystem_path(), path.string().view());
        EXPECT_EQ(file.data(), "text"sv.bytes());
        return IterationDecision::Continue;
    });
    EXPECT_EQ(files, 1u);

    Core::ResourceImplementationFile implementation { TRY_OR_FAIL(String::from_byte_string(directory.path().string())) };
    auto base = TRY_OR_FAIL(implementation.load_from_uri("resource://"sv));
    EXPECT_EQ(implementation.child_names(*base), children);
    auto file = TRY_OR_FAIL(implementation.load_from_uri("resource://caf\xe9/file\xff.txt"sv));
    EXPECT_EQ(file->data(), "text"sv.bytes());
}
#endif
