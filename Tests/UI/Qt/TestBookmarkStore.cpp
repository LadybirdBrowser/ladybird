/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonValue.h>
#include <LibCore/File.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/FaviconStore.h>
#include <UI/Qt/BookmarkStore.h>

#include <QTemporaryDir>

static URL::URL parse_url(StringView url)
{
    return URL::Parser::basic_parse(url).release_value();
}

static Optional<String> bookmark_favicon(Ladybird::BookmarkStore const& bookmarks, URL::URL const& url)
{
    return bookmarks.find_bookmark_by_url(url).value().bookmark().favicon_hash;
}

TEST_CASE(loaded_and_imported_items_get_ids_of_their_own)
{
    QTemporaryDir directory;
    VERIFY(directory.isValid());
    ByteString path = qPrintable(directory.filePath("Bookmarks.json"));

    auto items = R"~~~([
        {"id":"a","type":"folder","title":"A","children":[{"id":"b","type":"bookmark","url":"https://one.example/"}]},
        {"id":"b","type":"folder","title":"B","children":[{"id":"a","type":"bookmark","url":"https://two.example/"}]},
        {"id":"","type":"folder","title":"C","children":[]}
    ])~~~"sv;
    auto json = MUST(String::formatted(R"~~~({{"version":2,"items":{}}})~~~", items));
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write));
    MUST(file->write_until_depleted(json.bytes()));

    auto favicons = WebView::FaviconStore::create();
    auto bookmarks = Ladybird::BookmarkStore::create(path, *favicons);

    HashTable<String> ids;
    auto collect_ids = [&](auto& self, ReadonlySpan<Ladybird::BookmarkItem> items) -> void {
        for (auto const& item : items) {
            ids.set(item.id);
            if (item.is_folder())
                self(self, item.folder().children);
        }
    };
    collect_ids(collect_ids, bookmarks.root_items());
    EXPECT_EQ(ids.size(), 5u);
    EXPECT(!ids.contains(String {}));

    // The first item with an ID keeps it, so an import does not change the IDs of the items that were there before.
    EXPECT_EQ(bookmarks.find_item_by_id("a"sv)->folder().title, "A"_string);
    EXPECT_EQ(bookmarks.find_item_by_id("b"sv)->bookmark().url, parse_url("https://one.example/"sv));

    auto ids_before_import = move(ids);
    auto imported_items = MUST(JsonValue::from_string(items));
    bookmarks.import_items(imported_items.as_array());
    collect_ids(collect_ids, bookmarks.root_items());
    EXPECT_EQ(ids.size(), 11u);
    EXPECT(!ids.contains(String {}));
    for (auto const& id : ids_before_import)
        EXPECT(ids.contains(id));
}

TEST_CASE(editing_a_bookmark_replaces_the_favicon_for_a_new_page)
{
    auto favicons = WebView::FaviconStore::create();
    auto old_hash = favicons->add_favicon(MUST(ByteBuffer::copy("old site icon"sv.bytes()))).release_value();
    auto new_hash = favicons->add_favicon(MUST(ByteBuffer::copy("new page icon"sv.bytes()))).release_value();
    auto bookmarks = Ladybird::BookmarkStore::create({}, *favicons);

    auto old_page = parse_url("https://example.com/page"sv);
    auto old_page_fragment = parse_url("https://example.com/page#section"sv);
    auto old_icon_url = parse_url("https://example.com/favicon.ico"sv);
    auto new_page = parse_url("https://example.com/other"sv);
    auto uncached_page = parse_url("https://example.org/uncached"sv);

    bookmarks.add_bookmark(old_page, {}, {});
    bookmarks.update_favicon(old_page, old_hash, old_icon_url, {});
    auto id = bookmarks.find_bookmark_by_url(old_page).value().id;

    bookmarks.edit_bookmark(id, old_page_fragment, "Updated title"_string, {});
    EXPECT_EQ(bookmark_favicon(bookmarks, old_page_fragment), old_hash);
    EXPECT(bookmarks.find_item_by_id(id).value().bookmark().favicon_is_site_fallback);

    bookmarks.edit_bookmark(id, new_page, {}, new_hash);
    EXPECT_EQ(bookmark_favicon(bookmarks, new_page), new_hash);
    EXPECT(bookmarks.favicon_png(new_hash).has_value());
    EXPECT(!bookmarks.find_item_by_id(id).value().bookmark().favicon_is_site_fallback);

    bookmarks.edit_bookmark(id, uncached_page, {}, {});
    EXPECT(!bookmark_favicon(bookmarks, uncached_page).has_value());
}

TEST_CASE(bookmark_favicons_match_all_page_and_redirect_urls)
{
    auto favicons = WebView::FaviconStore::create();
    auto hash = favicons->add_favicon(MUST(ByteBuffer::copy("page icon"sv.bytes()))).release_value();
    auto bookmarks = Ladybird::BookmarkStore::create({}, *favicons);

    auto page = parse_url("https://www.example.com/page?q=1"sv);
    auto fragment = parse_url("https://www.example.com/page?q=1#section"sv);
    auto redirect = parse_url("http://example.com/start"sv);
    auto bookmark_with_credentials = parse_url("https://user:password@www.example.com/page?q=1"sv);
    auto other_query = parse_url("https://www.example.com/page?q=2"sv);
    auto other_path = parse_url("https://www.example.com/other"sv);

    for (auto const& url : { page, fragment, redirect, bookmark_with_credentials, other_query, other_path })
        bookmarks.add_bookmark(url, {}, {});
    auto folder = bookmarks.add_folder("Folder"_string);
    bookmarks.add_bookmark(page, {}, {}, folder);

    auto icon_url = parse_url("https://www.example.com/page-icon.png"sv);
    Array redirect_sources { redirect };
    bookmarks.update_favicon(page, hash, icon_url, redirect_sources);

    for (auto const& url : { page, fragment, redirect, bookmark_with_credentials })
        EXPECT_EQ(bookmark_favicon(bookmarks, url), hash);
    EXPECT_EQ(bookmarks.find_item_by_id(folder).value().folder().children[0].bookmark().favicon_hash, hash);
    EXPECT(!bookmark_favicon(bookmarks, other_query).has_value());
    EXPECT(!bookmark_favicon(bookmarks, other_path).has_value());
}

TEST_CASE(bookmark_root_favicons_are_refreshed_and_preserve_page_favicons)
{
    QTemporaryDir directory;
    VERIFY(directory.isValid());
    ByteString path = qPrintable(directory.filePath("Bookmarks.json"));
    auto favicons = WebView::FaviconStore::create();
    auto root_hash = favicons->add_favicon(MUST(ByteBuffer::copy("root icon"sv.bytes()))).release_value();
    auto new_root_hash = favicons->add_favicon(MUST(ByteBuffer::copy("new root icon"sv.bytes()))).release_value();
    auto page_hash = favicons->add_favicon(MUST(ByteBuffer::copy("page icon"sv.bytes()))).release_value();

    auto page = parse_url("https://www.example.com/page"sv);
    auto fallback_page = parse_url("http://example.com/fallback"sv);
    auto page_with_own_icon = parse_url("https://example.com/specific"sv);
    auto page_added_with_cached_root_icon = parse_url("https://example.com/added"sv);
    auto page_edited_with_cached_root_icon = parse_url("https://example.com/edited"sv);
    auto original_page_to_edit = parse_url("https://example.org/"sv);
    auto different_port = parse_url("https://example.com:8443/fallback"sv);
    auto different_host = parse_url("https://sub.example.com/fallback"sv);
    auto root_icon_url = parse_url("https://www.example.com/favicon.ico"sv);
    {
        auto bookmarks = Ladybird::BookmarkStore::create(path, *favicons);
        for (auto const& url : { fallback_page, different_port, different_host })
            bookmarks.add_bookmark(url, {}, {});
        bookmarks.add_bookmark(page_with_own_icon, {}, page_hash);

        auto parameterized_root_url = parse_url("https://www.example.com/favicon.ico?v=1"sv);
        bookmarks.update_favicon(page, root_hash, parameterized_root_url, {});
        EXPECT(!bookmark_favicon(bookmarks, fallback_page).has_value());

        bookmarks.update_favicon(page, root_hash, root_icon_url, {});
        EXPECT_EQ(bookmark_favicon(bookmarks, fallback_page), root_hash);

        bookmarks.add_bookmark(page_added_with_cached_root_icon, {}, root_hash, {}, true);
        bookmarks.add_bookmark(original_page_to_edit, {}, {});
        auto id = bookmarks.find_bookmark_by_url(original_page_to_edit)->id;
        bookmarks.edit_bookmark(id, page_edited_with_cached_root_icon, {}, root_hash, true);
    }

    auto bookmarks = Ladybird::BookmarkStore::create(path, *favicons);
    bookmarks.update_favicon(page, new_root_hash, root_icon_url, {});
    EXPECT_EQ(bookmark_favicon(bookmarks, fallback_page), new_root_hash);
    EXPECT_EQ(bookmark_favicon(bookmarks, page_added_with_cached_root_icon), new_root_hash);
    EXPECT_EQ(bookmark_favicon(bookmarks, page_edited_with_cached_root_icon), new_root_hash);
    EXPECT_EQ(bookmark_favicon(bookmarks, page_with_own_icon), page_hash);
    EXPECT(!bookmark_favicon(bookmarks, different_port).has_value());
    EXPECT(!bookmark_favicon(bookmarks, different_host).has_value());
}
