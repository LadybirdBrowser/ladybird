/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/FaviconStore.h>
#include <UI/Qt/BookmarkStore.h>

static URL::URL parse_url(StringView url)
{
    return URL::Parser::basic_parse(url).release_value();
}

static Optional<String> bookmark_favicon(Ladybird::BookmarkStore const& bookmarks, URL::URL const& url)
{
    return bookmarks.find_bookmark_by_url(url).value().bookmark().favicon_hash;
}

TEST_CASE(bookmark_favicons_match_all_page_urls)
{
    auto favicons = WebView::FaviconStore::create();
    auto hash = favicons->add_favicon(MUST(ByteBuffer::copy("page icon"sv.bytes()))).release_value();
    auto bookmarks = Ladybird::BookmarkStore::create({}, *favicons);

    auto page = parse_url("https://www.example.com/page?q=1"sv);
    auto fragment = parse_url("https://www.example.com/page?q=1#section"sv);
    auto bookmark_with_credentials = parse_url("https://user:password@www.example.com/page?q=1"sv);
    auto other_query = parse_url("https://www.example.com/page?q=2"sv);
    auto other_path = parse_url("https://www.example.com/other"sv);

    for (auto const& url : { page, fragment, bookmark_with_credentials, other_query, other_path })
        bookmarks.add_bookmark(url, {}, {});
    auto folder = bookmarks.add_folder("Folder"_string);
    bookmarks.add_bookmark(page, {}, {}, folder);

    bookmarks.update_favicon(page, hash);

    for (auto const& url : { page, fragment, bookmark_with_credentials })
        EXPECT_EQ(bookmark_favicon(bookmarks, url), hash);
    EXPECT_EQ(bookmarks.find_item_by_id(folder).value().folder().children[0].bookmark().favicon_hash, hash);
    EXPECT(!bookmark_favicon(bookmarks, other_query).has_value());
    EXPECT(!bookmark_favicon(bookmarks, other_path).has_value());
}
