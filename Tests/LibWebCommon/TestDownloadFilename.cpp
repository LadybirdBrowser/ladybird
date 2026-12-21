/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibHTTP/HeaderList.h>
#include <LibTest/TestCase.h>
#include <LibURL/Origin.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Loader/DownloadFilename.h>

TEST_CASE(sanitize_suggested_download_filename_replaces_invalid_utf8)
{
    EXPECT_EQ(Web::sanitize_suggested_download_filename("file-\xff\xfe.bin"sv), "file-\xef\xbf\xbd\xef\xbf\xbd.bin"sv);
}

TEST_CASE(sanitize_suggested_download_filename_keeps_valid_utf8)
{
    EXPECT_EQ(Web::sanitize_suggested_download_filename("caf\xc3\xa9.txt"sv), "caf\xc3\xa9.txt"sv);
}

TEST_CASE(suggested_download_filename_uses_inline_filename_of_cross_origin_response)
{
    auto url = URL::Parser::basic_parse("https://assets.example/3f2b9c1e-7a4d-4e0b-9c55"sv).release_value();
    auto interface_origin = URL::Parser::basic_parse("https://example.com/"sv)->origin();
    auto headers = HTTP::HeaderList::create({ { "Content-Disposition", "inline; filename=archive.zip" } });

    ByteString proposed_filename = "proposed.zip"sv;

    EXPECT_EQ(Web::suggested_download_filename(url, *headers, {}, interface_origin), "archive.zip"sv);
    EXPECT_EQ(Web::suggested_download_filename(url, *headers, proposed_filename, interface_origin), "archive.zip"sv);
}

TEST_CASE(suggested_download_filename_uses_url_of_cross_origin_response_without_filename)
{
    auto url = URL::Parser::basic_parse("https://assets.example/file.bin"sv).release_value();
    auto interface_origin = URL::Parser::basic_parse("https://example.com/"sv)->origin();
    auto headers = HTTP::HeaderList::create({ { "Content-Disposition", "inline" } });
    ByteString proposed_filename = "proposed.zip"sv;

    EXPECT_EQ(Web::suggested_download_filename(url, *headers, proposed_filename, interface_origin), "file.bin"sv);

    auto empty_filename_headers = HTTP::HeaderList::create({ { "Content-Disposition", "inline; filename=\"\"" } });
    EXPECT_EQ(Web::suggested_download_filename(url, *empty_filename_headers, {}, interface_origin), "file.bin"sv);
}

TEST_CASE(suggested_download_filename_treats_empty_filename_as_absent)
{
    auto url = URL::Parser::basic_parse("https://example.com/file.bin"sv).release_value();
    auto interface_origin = url.origin();
    ByteString proposed = "proposed.zip"sv;

    for (auto value : { "inline; filename=\"\""sv, "attachment; filename=\"\""sv, "inline; filename*=UTF-8''"sv }) {
        auto headers = HTTP::HeaderList::create({ { "Content-Disposition", value } });
        EXPECT_EQ(Web::suggested_download_filename(url, *headers, {}, interface_origin), "file.bin"sv);
        EXPECT_EQ(Web::suggested_download_filename(url, *headers, proposed, interface_origin), "proposed.zip"sv);
    }

    auto value = "inline; filename=archive.zip; filename*=UTF-8''"sv;
    auto headers = HTTP::HeaderList::create({ { "Content-Disposition", value } });
    EXPECT_EQ(Web::suggested_download_filename(url, *headers, {}, interface_origin), "archive.zip"sv);
}
