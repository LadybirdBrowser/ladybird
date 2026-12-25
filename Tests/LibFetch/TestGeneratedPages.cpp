/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Loader/GeneratedPagesLoader.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>

TEST_CASE(generated_pages_do_not_need_the_installed_resources)
{
    auto url = URL::Parser::basic_parse("https://ladybird.example/page"sv).release_value();
    auto error_page = MUST(Web::load_error_page(url, "The host has no address"sv, Web::MentionCertificateSetting::No, false));
    EXPECT(error_page.contains("https://ladybird.example/page"sv));
    EXPECT(error_page.contains("The host has no address"sv));

    Test::TemporaryDirectory directory { "TestGeneratedPages"sv };
    auto directory_page = MUST(Web::load_file_directory_page(directory.path().string()));
    EXPECT(directory_page.contains(directory.path().basename()));
}
