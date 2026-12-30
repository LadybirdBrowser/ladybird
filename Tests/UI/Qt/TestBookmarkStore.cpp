/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/JsonArray.h>
#include <AK/JsonValue.h>
#include <LibCore/File.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/BookmarkStore.h>
#include <LibWebView/FaviconStore.h>

#include <QDir>
#include <QFile>
#include <QTemporaryDir>

static URL::URL parse_url(StringView url)
{
    return URL::Parser::basic_parse(url).release_value();
}

static Optional<String> bookmark_favicon(WebView::BookmarkStore const& bookmarks, URL::URL const& url)
{
    return bookmarks.find_bookmark_by_url(url).value().bookmark().favicon_hash;
}

class ChangeCounter final : public WebView::BookmarkStoreObserver {
public:
    using BookmarkStoreObserver::BookmarkStoreObserver;

    size_t count { 0 };

private:
    virtual void bookmarks_changed() override { ++count; }
};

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
    auto bookmarks = WebView::BookmarkStore::create(path, *favicons);

    HashTable<String> ids;
    auto collect_ids = [&](auto& self, ReadonlySpan<WebView::BookmarkItem> items) -> void {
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
    EXPECT(bookmarks.import_items(imported_items.as_array()));
    collect_ids(collect_ids, bookmarks.root_items());
    EXPECT_EQ(ids.size(), 11u);
    EXPECT(!ids.contains(String {}));
    for (auto const& id : ids_before_import)
        EXPECT(ids.contains(id));

    // Bookmark All Tabs creates the folder and all of the tabs in one edit, even for repeated URLs.
    Vector<WebView::BookmarkItem::Bookmark> tabs {
        { .url = parse_url("https://one.example/"sv), .title = "First"_string, .favicon_hash = {} },
        { .url = parse_url("https://one.example/"sv), .title = "Second"_string, .favicon_hash = {} },
    };
    ChangeCounter changes { bookmarks };
    auto folder_id = bookmarks.add_folder("Saved Tabs"_string, "a"_string, {}, move(tabs)).release_value();
    EXPECT_EQ(changes.count, 1u);
    auto reloaded = WebView::BookmarkStore::create(path, *favicons);
    ids.clear();
    collect_ids(collect_ids, reloaded.root_items());
    EXPECT_EQ(ids.size(), 14u);
    EXPECT_EQ(reloaded.find_item_by_id("a"sv)->folder().children.last().id, folder_id);
    auto const& children = reloaded.find_item_by_id(folder_id)->folder().children;
    VERIFY(children.size() == 2);
    EXPECT_EQ(children[0].bookmark().title, "First"_string);
    EXPECT_EQ(children[1].bookmark().title, "Second"_string);

    auto serialized_size = bookmarks.serialize_items().serialized().byte_count();
    WebView::BookmarkItem candidate {
        .id = "bounded"_string,
        .date_added = UnixDateTime::now(),
        .last_modified = UnixDateTime::now(),
        .data = WebView::BookmarkItem::Folder { .title = "Bounded"_string, .children = {} },
    };
    bool limit_exceeded = false;
    EXPECT(!bookmarks.try_insert_item(candidate, {}, {}, serialized_size, &limit_exceeded).has_value());
    EXPECT(limit_exceeded);
    EXPECT(!bookmarks.find_item_by_id("bounded"sv).has_value());
    EXPECT_EQ(bookmarks.serialize_items().serialized().byte_count(), serialized_size);
    EXPECT(bookmarks.try_insert_item(move(candidate), {}, {}, serialized_size + 256).has_value());
    EXPECT(bookmarks.find_item_by_id("bounded"sv).has_value());
    auto existing = bookmarks.find_item_by_id("bounded"sv);
    VERIFY(existing.has_value());
    auto replacement = *existing;
    replacement.folder().title = "A much longer folder title"_string;
    auto current_size = bookmarks.serialize_items().serialized().byte_count();
    EXPECT(!bookmarks.can_replace_item(replacement, current_size));
    EXPECT(bookmarks.can_replace_item(replacement, current_size + 256));
    EXPECT_EQ(bookmarks.serialize_items().serialized().byte_count(), current_size);
}

TEST_CASE(editing_a_bookmark_replaces_the_favicon_for_a_new_page)
{
    auto favicons = WebView::FaviconStore::create();
    auto old_hash = favicons->add_favicon(MUST(ByteBuffer::copy("old site icon"sv.bytes()))).release_value();
    auto new_hash = favicons->add_favicon(MUST(ByteBuffer::copy("new page icon"sv.bytes()))).release_value();
    auto bookmarks = WebView::BookmarkStore::create({}, *favicons);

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
    EXPECT(!bookmarks.is_bookmarked(old_page));
    EXPECT(bookmarks.is_bookmarked(old_page, URL::ExcludeFragment::Yes));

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
    auto bookmarks = WebView::BookmarkStore::create({}, *favicons);

    auto page = parse_url("https://www.example.com/page?q=1"sv);
    auto fragment = parse_url("https://www.example.com/page?q=1#section"sv);
    auto redirect = parse_url("http://example.com/start"sv);
    auto bookmark_with_credentials = parse_url("https://user:password@www.example.com/page?q=1"sv);
    auto other_query = parse_url("https://www.example.com/page?q=2"sv);
    auto other_path = parse_url("https://www.example.com/other"sv);

    for (auto const& url : { page, fragment, redirect, bookmark_with_credentials, other_query, other_path })
        bookmarks.add_bookmark(url, {}, {});
    auto folder = bookmarks.add_folder("Folder"_string).release_value();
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
        auto bookmarks = WebView::BookmarkStore::create(path, *favicons);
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

    auto bookmarks = WebView::BookmarkStore::create(path, *favicons);
    bookmarks.update_favicon(page, new_root_hash, root_icon_url, {});
    EXPECT_EQ(bookmark_favicon(bookmarks, fallback_page), new_root_hash);
    EXPECT_EQ(bookmark_favicon(bookmarks, page_added_with_cached_root_icon), new_root_hash);
    EXPECT_EQ(bookmark_favicon(bookmarks, page_edited_with_cached_root_icon), new_root_hash);
    EXPECT_EQ(bookmark_favicon(bookmarks, page_with_own_icon), page_hash);
    EXPECT(!bookmark_favicon(bookmarks, different_port).has_value());
    EXPECT(!bookmark_favicon(bookmarks, different_host).has_value());
}

static WebView::BookmarkStore create_store_with_nested_folders(QTemporaryDir const& directory, WebView::FaviconStore& favicons)
{
    VERIFY(directory.isValid());
    ByteString path = qPrintable(directory.filePath("Bookmarks.json"));

    auto bookmark = [](StringView id) {
        return MUST(String::formatted(R"~~~({{"id":"{}","type":"bookmark","url":"https://{}.example/"}})~~~", id, id));
    };
    auto folder = [](StringView id, String const& children) {
        return MUST(String::formatted(R"~~~({{"id":"{}","type":"folder","title":"{}","children":[{}]}})~~~", id, id, children));
    };
    auto inner = folder("inner"sv, bookmark("d"sv));
    auto outer = folder("outer"sv, MUST(String::formatted("{},{},{}", bookmark("b"sv), inner, bookmark("c"sv))));
    auto json = MUST(String::formatted(R"~~~({{"version":2,"items":[{},{},{},{}]}})~~~", bookmark("a"sv), outer, bookmark("e"sv), bookmark("f"sv)));

    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write));
    MUST(file->write_until_depleted(json.bytes()));
    return WebView::BookmarkStore::create(path, favicons);
}

static String describe(ReadonlySpan<WebView::BookmarkItem> items)
{
    Vector<String> descriptions;
    for (auto const& item : items)
        descriptions.append(item.is_folder() ? MUST(String::formatted("{}({})", item.id, describe(item.folder().children))) : item.id);
    return MUST(String::join(' ', descriptions));
}

TEST_CASE(moving_several_items_keeps_the_given_order_and_notifies_once)
{
    QTemporaryDir directory;
    auto favicons = WebView::FaviconStore::create();
    auto bookmarks = create_store_with_nested_folders(directory, *favicons);
    ChangeCounter changes { bookmarks };
    EXPECT_EQ(describe(bookmarks.root_items()), "a outer(b inner(d) c) e f"sv);

    // The items come from different folders, and the index counts the ones that are moved from before it.
    bookmarks.move_items(Array { "a"_string, "d"_string, "f"_string }, {}, 3);
    EXPECT_EQ(describe(bookmarks.root_items()), "outer(b inner() c) e a d f"sv);
    EXPECT_EQ(changes.count, 1u);

    bookmarks.move_items(Array { "e"_string, "inner"_string }, "outer"_string, NumericLimits<size_t>::max());
    EXPECT_EQ(describe(bookmarks.root_items()), "outer(b c e inner()) a d f"sv);
    EXPECT_EQ(changes.count, 2u);

    auto reloaded = WebView::BookmarkStore::create(qPrintable(directory.filePath("Bookmarks.json")), *favicons);
    EXPECT_EQ(describe(reloaded.root_items()), "outer(b c e inner()) a d f"sv);

    // Replacing the file with a directory makes the atomic write fail on every platform.
    auto path = directory.filePath("Bookmarks.json");
    VERIFY(QFile::remove(path));
    VERIFY(QDir().mkdir(path));
    Vector<WebView::BookmarkItem::Bookmark> tabs {
        { .url = parse_url("https://one.example/"sv), .title = {}, .favicon_hash = {} },
        { .url = parse_url("https://two.example/"sv), .title = {}, .favicon_hash = {} },
    };
    EXPECT(!bookmarks.add_folder("Saved Tabs"_string, "outer"_string, {}, move(tabs)).has_value());
    EXPECT(!bookmarks.import_items(bookmarks.serialize_items().as_array()));
    EXPECT(!bookmarks.add_folder("Unsaved"_string).has_value());
    EXPECT(!bookmarks.edit_bookmark("a"sv, parse_url("https://changed.example/"sv), "Unsaved"_string, {}));
    EXPECT(!bookmarks.move_item("a"_string, {}, 0));
    EXPECT(!bookmarks.remove_item("a"_string));
    auto favicon = favicons->add_favicon(MUST(ByteBuffer::copy("new icon"sv.bytes()))).release_value();
    bookmarks.update_favicon(parse_url("https://a.example/"sv), favicon, {}, {});
    EXPECT_EQ(describe(bookmarks.root_items()), "outer(b c e inner()) a d f"sv);
    EXPECT(!bookmarks.find_item_by_id("a"sv)->bookmark().title.has_value());
    EXPECT(!bookmarks.find_item_by_id("a"sv)->bookmark().favicon_hash.has_value());
    EXPECT_EQ(changes.count, 2u);

    auto unreadable = WebView::BookmarkStore::create(qPrintable(path), *favicons);
    EXPECT(!unreadable.add_folder("Unsaved"_string).has_value());
    EXPECT(unreadable.root_items().is_empty());

    auto malformed_path = directory.filePath("MalformedBookmarks.json");
    QByteArray malformed_contents = R"({"version":2,"items":{}})";
    QFile malformed_file { malformed_path };
    VERIFY(malformed_file.open(QIODevice::WriteOnly));
    VERIFY(malformed_file.write(malformed_contents) == malformed_contents.size());
    malformed_file.close();
    auto malformed = WebView::BookmarkStore::create(qPrintable(malformed_path), *favicons);
    EXPECT(!malformed.add_folder("Unsaved"_string).has_value());
    VERIFY(malformed_file.open(QIODevice::ReadOnly));
    EXPECT(malformed_file.readAll() == malformed_contents);
}

TEST_CASE(moving_a_folder_along_with_items_in_it_keeps_them_in_it)
{
    QTemporaryDir directory;
    auto favicons = WebView::FaviconStore::create();
    auto bookmarks = create_store_with_nested_folders(directory, *favicons);

    bookmarks.move_items(Array { "b"_string, "inner"_string, "d"_string }, {}, 0);
    EXPECT_EQ(describe(bookmarks.root_items()), "b inner(d) a outer(c) e f"sv);
}

TEST_CASE(items_can_move_by_the_ids_that_the_store_returns)
{
    QTemporaryDir directory;
    auto favicons = WebView::FaviconStore::create();
    auto bookmarks = create_store_with_nested_folders(directory, *favicons);

    bookmarks.move_item(bookmarks.root_items()[0].id, {}, NumericLimits<size_t>::max());
    EXPECT_EQ(describe(bookmarks.root_items()), "outer(b inner(d) c) e f a"sv);

    bookmarks.move_item(bookmarks.root_items()[1].id, {}, 0);
    EXPECT_EQ(describe(bookmarks.root_items()), "e outer(b inner(d) c) f a"sv);
    bookmarks.move_item(bookmarks.root_items()[0].id, bookmarks.root_items()[1].id, 0);
    EXPECT_EQ(describe(bookmarks.root_items()), "outer(e b inner(d) c) f a"sv);
}

TEST_CASE(folders_cannot_move_into_themselves)
{
    QTemporaryDir directory;
    auto favicons = WebView::FaviconStore::create();
    auto bookmarks = create_store_with_nested_folders(directory, *favicons);
    ChangeCounter changes { bookmarks };

    // None of the items move, rather than only the ones that could.
    bookmarks.move_items(Array { "a"_string, "outer"_string }, "inner"_string, 0);
    bookmarks.move_items(Array { "a"_string, "outer"_string }, "outer"_string, 0);
    EXPECT_EQ(describe(bookmarks.root_items()), "a outer(b inner(d) c) e f"sv);
    EXPECT_EQ(changes.count, 0u);

    auto serialized_size = bookmarks.serialize_items().serialized().byte_count();
    EXPECT(!bookmarks.move_item("b"_string, "inner"_string, 0, 0));
    EXPECT_EQ(describe(bookmarks.root_items()), "a outer(b inner(d) c) e f"sv);
    EXPECT_EQ(changes.count, 0u);
    EXPECT(bookmarks.move_item("b"_string, "inner"_string, 0, serialized_size + 256));
    EXPECT_EQ(describe(bookmarks.root_items()), "a outer(inner(b d) c) e f"sv);
}

TEST_CASE(items_do_not_move_into_a_folder_that_no_longer_exists)
{
    QTemporaryDir directory;
    auto favicons = WebView::FaviconStore::create();
    auto bookmarks = create_store_with_nested_folders(directory, *favicons);
    bookmarks.remove_item("inner"_string);
    ChangeCounter changes { bookmarks };

    bookmarks.move_item("b"_string, "inner"_string, 0);
    bookmarks.move_items(Array { "b"_string, "e"_string }, "inner"_string, 0);
    EXPECT_EQ(describe(bookmarks.root_items()), "a outer(b c) e f"sv);
    EXPECT_EQ(changes.count, 0u);
}

TEST_CASE(removing_several_items_notifies_once)
{
    QTemporaryDir directory;
    auto favicons = WebView::FaviconStore::create();
    auto bookmarks = create_store_with_nested_folders(directory, *favicons);
    ChangeCounter changes { bookmarks };

    EXPECT(!bookmarks.remove_item("b"_string, 0));
    EXPECT_EQ(describe(bookmarks.root_items()), "a outer(b inner(d) c) e f"sv);
    EXPECT_EQ(changes.count, 0u);

    bookmarks.remove_items(Array { "a"_string, "inner"_string, "d"_string, "f"_string });
    EXPECT_EQ(describe(bookmarks.root_items()), "outer(b c) e"sv);
    EXPECT_EQ(changes.count, 1u);

    bookmarks.remove_items(Array { "unknown"_string });
    EXPECT_EQ(changes.count, 1u);
}
