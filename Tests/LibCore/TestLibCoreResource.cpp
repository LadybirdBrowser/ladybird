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

    Core::ResourceImplementationFile implementation { MUST(String::from_byte_string(base_directory.string())) };

    EXPECT(!TRY_OR_FAIL(implementation.load_from_uri("resource://inside.txt"sv))->is_directory());
    EXPECT(!TRY_OR_FAIL(implementation.load_from_uri("resource://../base/inside.txt"sv))->is_directory());
    EXPECT(TRY_OR_FAIL(implementation.load_from_uri("resource://"sv))->is_directory());

    EXPECT(implementation.load_from_uri("resource://../outside.txt"sv).is_error());
    EXPECT(implementation.load_from_uri("resource://..\\outside.txt"sv).is_error());
    EXPECT(implementation.load_from_uri("resource://inside.txt/../../outside.txt"sv).is_error());
    EXPECT(implementation.load_from_uri("resource://.."sv).is_error());
}
