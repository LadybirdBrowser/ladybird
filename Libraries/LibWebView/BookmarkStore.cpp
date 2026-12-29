/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Base64.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonObjectSerializer.h>
#include <AK/NumericLimits.h>
#include <AK/Random.h>
#include <AK/StringBuilder.h>
#include <LibCore/File.h>
#include <LibFileSystem/FileSystem.h>
#include <LibURL/Parser.h>
#include <LibWebView/BookmarkStore.h>
#include <LibWebView/FaviconStore.h>
#include <LibWebView/URL.h>
#include <LibWebView/Utilities.h>
#include <RustFFI.h>

namespace WebView {

static constexpr auto VERSION_KEY = "version"sv;
static constexpr auto ITEMS_KEY = "items"sv;
static constexpr auto TYPE_KEY = "type"sv;
static constexpr auto ID_KEY = "id"sv;
static constexpr auto URL_KEY = "url"sv;
static constexpr auto TITLE_KEY = "title"sv;
static constexpr auto FAVICON_KEY = "favicon"sv;
static constexpr auto FAVICON_HASH_KEY = "faviconHash"sv;
static constexpr auto FAVICON_IS_SITE_FALLBACK_KEY = "faviconIsSiteFallback"sv;
static constexpr auto CHILDREN_KEY = "children"sv;
static constexpr auto DATE_ADDED_KEY = "dateAdded"sv;
static constexpr auto LAST_MODIFIED_KEY = "lastModified"sv;

static constexpr auto TYPE_BOOKMARK = "bookmark"sv;
static constexpr auto TYPE_FOLDER = "folder"sv;

static Vector<BookmarkItem> parse_bookmark_items(JsonArray const& array)
{
    Vector<BookmarkItem> items;
    items.ensure_capacity(array.size());

    array.for_each([&](JsonValue const& value) {
        if (!value.is_object())
            return;
        auto const& object = value.as_object();

        auto id = object.get_string(ID_KEY);
        if (!id.has_value())
            return;

        auto type = object.get_string(TYPE_KEY);
        auto title = object.get_string(TITLE_KEY);

        auto date_added = UnixDateTime {};
        if (auto date_added_ms = object.get_integer<i64>(DATE_ADDED_KEY); date_added_ms.has_value())
            date_added = UnixDateTime::from_milliseconds_since_epoch(*date_added_ms);

        auto last_modified = UnixDateTime {};
        if (auto last_modified_ms = object.get_integer<i64>(LAST_MODIFIED_KEY); last_modified_ms.has_value())
            last_modified = UnixDateTime::from_milliseconds_since_epoch(*last_modified_ms);

        if (type == TYPE_BOOKMARK) {
            auto url_string = object.get_string(URL_KEY);
            if (!url_string.has_value())
                return;

            auto url = URL::Parser::basic_parse(*url_string);
            if (!url.has_value())
                return;

            auto favicon_hash = object.get_string(FAVICON_HASH_KEY).map([](auto hash) { return hash; });

            items.empend(
                id.release_value(),
                date_added,
                last_modified,
                BookmarkItem::Bookmark {
                    .url = url.release_value(),
                    .title = title.map([](auto title) { return title; }),
                    .favicon_hash = move(favicon_hash),
                    .favicon_is_site_fallback = object.get_bool(FAVICON_IS_SITE_FALLBACK_KEY).value_or(false),
                });
        } else if (type == TYPE_FOLDER) {
            Vector<BookmarkItem> children;
            if (auto children_array = object.get_array(CHILDREN_KEY); children_array.has_value())
                children = parse_bookmark_items(*children_array);

            items.empend(
                id.release_value(),
                date_added,
                last_modified,
                BookmarkItem::Folder {
                    .title = title.map([](auto title) { return title; }),
                    .children = move(children),
                });
        }
    });

    return items;
}

static void make_ids_unique(Vector<BookmarkItem>& items, HashTable<String>& seen_ids)
{
    for (auto& item : items) {
        while (seen_ids.set(item.id) != HashSetResult::InsertedNewEntry)
            item.id = generate_random_uuid();
        if (item.is_folder())
            make_ids_unique(item.folder().children, seen_ids);
    }
}

static void make_ids_unique(Vector<BookmarkItem>& items)
{
    // The folder chooser uses the empty ID for the bookmarks bar. WebExtensions also supplies
    // a root and four folders of its own (see ROOT_ID and STANDARD_FOLDERS in bookmarks.rs).
    HashTable<String> seen_ids;
    for (auto const& id : { ""_string, "root________"_string, "menu________"_string, "toolbar_____"_string, "unfiled_____"_string, "mobile______"_string })
        seen_ids.set(id);
    make_ids_unique(items, seen_ids);
}

static JsonObject serialize_bookmark_item(BookmarkItem const& item, BookmarkStore::FaviconReader const& read_favicon)
{
    JsonObject object;
    object.set(ID_KEY, item.id);
    object.set(DATE_ADDED_KEY, item.date_added.milliseconds_since_epoch());
    object.set(LAST_MODIFIED_KEY, item.last_modified.milliseconds_since_epoch());

    item.data.visit(
        [&](BookmarkItem::Bookmark const& bookmark) {
            object.set(TYPE_KEY, TYPE_BOOKMARK);
            object.set(URL_KEY, bookmark.url.serialize());

            if (bookmark.title.has_value())
                object.set(TITLE_KEY, *bookmark.title);

            if (bookmark.favicon_hash.has_value()) {
                object.set(FAVICON_HASH_KEY, *bookmark.favicon_hash);
                if (bookmark.favicon_is_site_fallback)
                    object.set(FAVICON_IS_SITE_FALLBACK_KEY, true);

                if (read_favicon) {
                    if (auto favicon_png = read_favicon(*bookmark.favicon_hash); favicon_png.has_value()) {
                        if (auto favicon_base64_png = encode_base64(favicon_png->bytes()); !favicon_base64_png.is_error())
                            object.set(FAVICON_KEY, favicon_base64_png.release_value());
                    }
                }
            }
        },
        [&](BookmarkItem::Folder const& folder) {
            object.set(TYPE_KEY, TYPE_FOLDER);

            if (folder.title.has_value())
                object.set(TITLE_KEY, *folder.title);

            JsonArray children;
            children.ensure_capacity(folder.children.size());

            for (auto const& child : folder.children)
                children.must_append(serialize_bookmark_item(child, read_favicon));

            object.set(CHILDREN_KEY, move(children));
        });

    return object;
}

static Vector<BookmarkItem> create_default_bookmarks()
{
    auto now = UnixDateTime::now();

    return {
        {
            .id = generate_random_uuid(),
            .date_added = now,
            .last_modified = now,
            .data = BookmarkItem::Bookmark {
                .url = URL::Parser::basic_parse("https://ladybird.org/"sv).release_value(),
                .title = "Ladybird"_string,
                .favicon_hash = {},
            },
        },
        {
            .id = generate_random_uuid(),
            .date_added = now,
            .last_modified = now,
            .data = BookmarkItem::Bookmark {
                .url = URL::Parser::basic_parse("https://github.com/LadybirdBrowser/ladybird"sv).release_value(),
                .title = "Ladybird GitHub"_string,
                .favicon_hash = {},
            },
        },
        {
            .id = generate_random_uuid(),
            .date_added = now,
            .last_modified = now,
            .data = BookmarkItem::Bookmark {
                .url = URL::Parser::basic_parse("https://discord.com/invite/nvfjVJ4Svh"sv).release_value(),
                .title = "Ladybird Discord"_string,
                .favicon_hash = {},
            },
        },
    };
}

BookmarkStore BookmarkStore::create(ByteString bookmarks_path, FaviconStore& favicon_store)
{
    BookmarkStore store { move(bookmarks_path), favicon_store };

    if (!FileSystem::exists(store.m_bookmarks_path)) {
        store.m_items = create_default_bookmarks();
        store.read_missing_favicons();
        store.persist_bookmarks(store.m_items);
        return store;
    }

    auto bookmarks_json = read_json_file(store.m_bookmarks_path);
    if (bookmarks_json.is_error()) {
        warnln("Unable to read Ladybird bookmarks: {}", bookmarks_json.error());
        store.m_load_failed = true;
        return store;
    }

    if (auto items = bookmarks_json.value().get_array(ITEMS_KEY); items.has_value())
        store.load_items(*items);
    return store;
}

BookmarkStore BookmarkStore::create_transient(JsonArray const& items, FaviconStore& favicon_store)
{
    BookmarkStore store { {}, favicon_store };
    store.load_items(items);
    return store;
}

BookmarkStore::BookmarkStore(ByteString bookmarks_path, FaviconStore& favicon_store)
    : m_bookmarks_path(move(bookmarks_path))
    , m_favicon_store(favicon_store)
{
}

void BookmarkStore::load_items(JsonArray const& items)
{
    m_items = parse_bookmark_items(items);
    make_ids_unique(m_items);
    read_missing_favicons();
}

static Optional<BookmarkItem const&> find_bookmark_by_url_impl(ReadonlySpan<BookmarkItem> items, URL::URL const& url, URL::ExcludeFragment exclude_fragment)
{
    for (auto const& item : items) {
        if (item.is_bookmark() && item.bookmark().url.equals(url, exclude_fragment))
            return item;

        if (item.is_folder()) {
            if (auto found = find_bookmark_by_url_impl(item.folder().children, url, exclude_fragment); found.has_value())
                return found;
        }
    }

    return {};
}

bool BookmarkStore::is_bookmarked(URL::URL const& url, URL::ExcludeFragment exclude_fragment) const
{
    return find_bookmark_by_url_impl(m_items, url, exclude_fragment).has_value();
}

Optional<BookmarkItem const&> BookmarkStore::find_bookmark_by_url(URL::URL const& url) const
{
    return find_bookmark_by_url_impl(m_items, url, URL::ExcludeFragment::No);
}

template<typename ListType>
static Optional<CopyConst<ListType, BookmarkItem>&> find_item_by_id_impl(ListType& items, StringView id, BookmarkPosition* position = nullptr, Optional<String const&> parent_id = {})
{
    for (size_t index = 0; index < items.size(); ++index) {
        auto& item = items[index];
        if (item.id == id) {
            if (position)
                *position = { parent_id.copy(), index };
            return item;
        }

        if (item.is_folder()) {
            if (auto found = find_item_by_id_impl(item.folder().children, id, position, item.id); found.has_value())
                return found;
        }
    }

    return {};
}

Optional<BookmarkItem const&> BookmarkStore::find_item_by_id(StringView id, BookmarkPosition* position) const
{
    return find_item_by_id_impl(m_items, id, position);
}

static Vector<BookmarkItem>& find_target_folder(Vector<BookmarkItem>& items, Optional<String const&> target_folder_id)
{
    if (target_folder_id.has_value()) {
        if (auto target = find_item_by_id_impl(items, *target_folder_id); target.has_value() && target->is_folder())
            return target->folder().children;
    }

    return items;
}

// dateGroupModified includes changes to the contents of descendant folders. A single move or removal
// can affect several branches, so update all their ancestors in one walk.
static bool update_folder_dates(Vector<BookmarkItem>& items, HashTable<String> const& changed_folders, UnixDateTime now)
{
    bool changed = false;
    for (auto& item : items) {
        if (!item.is_folder())
            continue;
        if (update_folder_dates(item.folder().children, changed_folders, now) || changed_folders.contains(item.id)) {
            item.last_modified = now;
            changed = true;
        }
    }
    return changed;
}

Optional<String> BookmarkStore::insert_item(BookmarkItem item, Optional<String const&> target_folder_id, Optional<size_t> index)
{
    auto items = m_items;
    auto& folder = find_target_folder(items, target_folder_id);
    auto at = min(index.value_or(folder.size()), folder.size());
    // A folder that disappeared while the dialog was open falls back to the root.
    BookmarkPosition position { &folder == &items ? Optional<String> {} : target_folder_id.copy(), at };
    auto id = item.id;
    folder.insert(at, move(item));
    if (position.parent_id.has_value()) {
        HashTable<String> changed_folders;
        changed_folders.set(*position.parent_id);
        update_folder_dates(items, changed_folders, folder[at].last_modified);
    }

    auto const& created = folder[at];
    if (!commit_items(move(items)))
        return {};
    notify_change({ BookmarkChange::Kind::Created, created, move(position) });
    notify_observers();
    return id;
}

BookmarkItem BookmarkStore::create_bookmark(BookmarkItem::Bookmark bookmark, UnixDateTime now)
{
    if (bookmark.favicon_hash.has_value())
        cache_favicon(*bookmark.favicon_hash);

    return {
        .id = generate_random_uuid(),
        .date_added = now,
        .last_modified = now,
        .data = move(bookmark),
    };
}

Optional<String> BookmarkStore::add_bookmark(URL::URL url, Optional<String> title, Optional<String> favicon_hash, Optional<String const&> target_folder_id, bool favicon_is_site_fallback, Optional<size_t> index)
{
    BookmarkItem::Bookmark bookmark {
        .url = move(url),
        .title = move(title),
        .favicon_hash = move(favicon_hash),
        .favicon_is_site_fallback = favicon_is_site_fallback,
    };
    return insert_item(create_bookmark(move(bookmark), UnixDateTime::now()), target_folder_id, index);
}

Optional<String> BookmarkStore::add_folder(Optional<String> title, Optional<String const&> target_folder_id, Optional<size_t> index, Vector<BookmarkItem::Bookmark> bookmarks)
{
    auto now = UnixDateTime::now();
    Vector<BookmarkItem> children;
    children.ensure_capacity(bookmarks.size());
    for (auto& bookmark : bookmarks)
        children.unchecked_append(create_bookmark(move(bookmark), now));

    BookmarkItem item {
        .id = generate_random_uuid(),
        .date_added = now,
        .last_modified = now,
        .data = BookmarkItem::Folder {
            .title = move(title),
            .children = move(children),
        },
    };

    return insert_item(move(item), target_folder_id, index);
}

bool BookmarkStore::import_items(JsonArray const& items_array)
{
    auto imported_items = parse_bookmark_items(items_array);
    if (imported_items.is_empty())
        return false;

    auto now = UnixDateTime::now();

    auto items = m_items;
    items.append({
        .id = generate_random_uuid(),
        .date_added = now,
        .last_modified = now,
        .data = BookmarkItem::Folder {
            .title = "Imported Bookmarks"_string,
            .children = move(imported_items),
        },
    });

    make_ids_unique(items);
    if (!commit_items(move(items)))
        return false;

    read_missing_favicons();
    notify_change({ BookmarkChange::Kind::Created, m_items.last(), { {}, m_items.size() - 1 } });
    notify_observers();
    return true;
}

bool BookmarkStore::edit_bookmark(StringView id, URL::URL url, Optional<String> title, Optional<String> favicon_hash, bool favicon_is_site_fallback, FolderChange folder_change)
{
    auto items = m_items;
    BookmarkPosition position;
    auto item = find_item_by_id_impl(items, id, &position);
    if (!item.has_value() || !item->is_bookmark())
        return false;

    auto& bookmark = item->bookmark();
    auto title_changed = bookmark.title != title;
    auto url_changed = !bookmark.url.equals(url);
    if (!bookmark.url.equals(url, URL::ExcludeFragment::Yes)) {
        if (favicon_hash.has_value())
            cache_favicon(*favicon_hash);
        bookmark.favicon_hash = move(favicon_hash);
        bookmark.favicon_is_site_fallback = favicon_is_site_fallback;
    }

    bookmark.url = move(url);
    bookmark.title = move(title);
    item->last_modified = UnixDateTime::now();

    return commit_edit(move(items), *item, { title_changed, url_changed }, position, folder_change);
}

bool BookmarkStore::edit_folder(StringView id, Optional<String> title, FolderChange folder_change)
{
    auto items = m_items;
    BookmarkPosition position;
    auto item = find_item_by_id_impl(items, id, &position);
    if (!item.has_value() || !item->is_folder())
        return false;

    bool title_changed = item->folder().title != title;
    item->folder().title = move(title);
    item->last_modified = UnixDateTime::now();

    return commit_edit(move(items), *item, { .title = title_changed }, position, folder_change);
}

bool BookmarkStore::commit_edit(Vector<BookmarkItem> items, BookmarkItem const& item, EditedFields fields, BookmarkPosition const& position, FolderChange const& folder_change)
{
    // Only move the item if the user changed folders and it isn't already where they want it.
    if (folder_change.original != folder_change.selected && position.parent_id != folder_change.selected)
        return commit_move(move(items), { &item.id, 1 }, folder_change.selected, NumericLimits<size_t>::max(), fields);

    if (!fields.title && !fields.url)
        return true;
    if (!commit_items(move(items)))
        return false;
    notify_edit(item, fields);
    notify_observers();
    return true;
}

void BookmarkStore::notify_edit(BookmarkItem const& item, EditedFields fields)
{
    if (fields.title || fields.url)
        notify_change({ .kind = BookmarkChange::Kind::Changed, .item = item, .title_changed = fields.title, .url_changed = fields.url });
}

struct TakenBookmark {
    BookmarkItem item;
    BookmarkPosition position;
};

// Takes the items with the given IDs out of the tree. An item inside of a folder that is taken stays in that folder.
static HashMap<String, TakenBookmark> take_items(Vector<BookmarkItem>& items, OrderedHashTable<String> const& ids)
{
    HashMap<String, TakenBookmark> taken_items;

    auto take_items_from = [&](auto& self, Vector<BookmarkItem>& list, Optional<String const&> parent_id) -> void {
        size_t index = 0;
        list.remove_all_matching([&](BookmarkItem& item) {
            auto old_index = index++;
            if (!ids.contains(item.id))
                return false;
            auto id = item.id;
            taken_items.set(move(id), TakenBookmark { move(item), { parent_id.copy(), old_index } });
            return true;
        });

        for (auto& item : list) {
            if (item.is_folder())
                self(self, item.folder().children, item.id);
        }
    };
    take_items_from(take_items_from, items, {});

    return taken_items;
}

static OrderedHashTable<String> to_id_set(ReadonlySpan<String> ids)
{
    OrderedHashTable<String> id_set;
    for (auto const& id : ids)
        id_set.set(id);
    return id_set;
}

bool BookmarkStore::remove_item(String const& id)
{
    return remove_items({ &id, 1 });
}

bool BookmarkStore::remove_items(ReadonlySpan<String> ids)
{
    auto id_set = to_id_set(ids);
    auto items = m_items;
    auto removed = take_items(items, id_set);
    if (removed.is_empty())
        return false;

    HashTable<String> changed_folders;
    for (auto const& entry : removed) {
        if (auto const& parent = entry.value.position.parent_id; parent.has_value())
            changed_folders.set(*parent);
    }
    if (!changed_folders.is_empty())
        update_folder_dates(items, changed_folders, UnixDateTime::now());

    if (!commit_items(move(items)))
        return false;
    for (auto const& id : id_set) {
        if (auto item = removed.get(id); item.has_value())
            notify_change({ BookmarkChange::Kind::Removed, item->item, item->position });
    }
    notify_observers();
    return true;
}

static bool is_descendant_of(BookmarkItem const& ancestor, StringView descendant_id)
{
    if (!ancestor.is_folder())
        return false;

    for (auto const& child : ancestor.folder().children) {
        if (child.id == descendant_id)
            return true;
        if (is_descendant_of(child, descendant_id))
            return true;
    }

    return false;
}

bool BookmarkStore::move_item(String const& id, Optional<String const&> target_folder_id, size_t index)
{
    return move_items({ &id, 1 }, target_folder_id, index);
}

bool BookmarkStore::move_items(ReadonlySpan<String> ids, Optional<String const&> target_folder_id, size_t index)
{
    return commit_move(m_items, ids, target_folder_id, index, {});
}

bool BookmarkStore::commit_move(Vector<BookmarkItem> items, ReadonlySpan<String> ids, Optional<String const&> target_folder_id, size_t index, EditedFields fields)
{
    if (target_folder_id.has_value()) {
        // The folder may have been deleted since the user chose it.
        if (auto target = find_item_by_id(*target_folder_id); !target.has_value() || !target->is_folder())
            return false;

        for (auto const& id : ids) {
            if (id == *target_folder_id)
                return false;

            // Disallow moving a folder to one of its own descendents.
            if (auto item = find_item_by_id(id); item.has_value() && is_descendant_of(*item, *target_folder_id))
                return false;
        }
    }

    auto id_set = to_id_set(ids);
    auto target_id = target_folder_id.copy();

    // The caller provides the index relative to the original list (before removal). Adjust for the moved items that were
    // before the target position.
    auto const& original_list = find_target_folder(m_items, target_folder_id);
    index = min(index, original_list.size());
    for (auto const& item : original_list.span().trim(index)) {
        if (id_set.contains(item.id))
            --index;
    }

    auto moved_items = take_items(items, id_set);
    if (moved_items.is_empty())
        return false;

    // We cannot hold a reference to the target list across the removal, as that may shift elements in memory and
    // invalidate the reference.
    auto& target_list = find_target_folder(items, target_id);
    auto now = UnixDateTime::now();

    HashTable<String> changed_folders;
    auto const first_index = index;
    for (auto const& id : id_set) {
        auto taken = moved_items.get(id);
        if (!taken.has_value())
            continue;

        if (taken->position.parent_id != target_id || taken->position.index != index) {
            taken->item.last_modified = now;
            if (taken->position.parent_id.has_value())
                changed_folders.set(*taken->position.parent_id);
            if (target_id.has_value())
                changed_folders.set(*target_id);
        }
        target_list.insert(index++, move(taken->item));
    }
    if (!changed_folders.is_empty())
        update_folder_dates(items, changed_folders, now);

    if (!commit_items(move(items)))
        return false;

    // Observers see the final order, even when several items were moved together.
    auto const& committed_list = find_target_folder(m_items, target_id);
    for (auto i = first_index; i < index; ++i) {
        auto const& item = committed_list[i];
        auto const& previous = moved_items.get(item.id)->position;
        BookmarkPosition position { target_id, i };
        notify_edit(item, fields);
        if (position != previous)
            notify_change({ BookmarkChange::Kind::Moved, item, move(position), previous });
    }
    notify_observers();
    return true;
}

static void for_each_bookmark(Vector<BookmarkItem>& items, auto const& callback)
{
    for (auto& item : items) {
        if (item.is_folder())
            for_each_bookmark(item.folder().children, callback);
        else
            callback(item);
    }
}

void BookmarkStore::update_favicon(URL::URL const& page_url, String const& favicon_hash, Optional<URL::URL const&> icon_url, ReadonlySpan<URL::URL> redirect_sources)
{
    auto normalized_page_url = favicon_page_url(page_url);
    Optional<String> root_site;
    if (icon_url.has_value() && is_root_favicon(page_url, *icon_url))
        root_site = favicon_site_key(page_url);

    bool favicon_is_referenced = false;
    HashMap<String, bool> changed_bookmarks;
    for_each_bookmark(m_items, [&](BookmarkItem const& item) {
        auto const& bookmark = item.bookmark();
        favicon_is_referenced |= bookmark.favicon_hash == favicon_hash;

        auto normalized_bookmark_url = favicon_page_url(bookmark.url);
        auto matches_page = normalized_bookmark_url.equals(normalized_page_url, URL::ExcludeFragment::Yes)
            || any_of(redirect_sources, [&](auto const& source) {
                   return normalized_bookmark_url.equals(favicon_page_url(source), URL::ExcludeFragment::Yes);
               });
        auto matches_site = root_site.has_value() && root_site == favicon_site_key(bookmark.url);
        if (!matches_page) {
            if (!matches_site)
                return;
            if (!bookmark.favicon_is_site_fallback && bookmark.favicon_hash.has_value() && m_favicons.contains(*bookmark.favicon_hash))
                return;
        }

        favicon_is_referenced = true;
        if (bookmark.favicon_hash == favicon_hash && bookmark.favicon_is_site_fallback == matches_site)
            return;

        changed_bookmarks.set(item.id, matches_site);
    });

    if (!favicon_is_referenced)
        return;

    auto favicon_became_available = cache_favicon(favicon_hash);
    bool bookmarks_changed = false;
    if (!changed_bookmarks.is_empty()) {
        // A favicon hash can also push the serialized items over the reader's limit.
        auto items = m_items;
        auto now = UnixDateTime::now();
        for_each_bookmark(items, [&](BookmarkItem& item) {
            if (auto matches_site = changed_bookmarks.get(item.id); matches_site.has_value()) {
                item.bookmark().favicon_hash = favicon_hash;
                item.bookmark().favicon_is_site_fallback = *matches_site;
                item.last_modified = now;
            }
        });
        bookmarks_changed = commit_items(move(items));
    }

    if (bookmarks_changed || favicon_became_available)
        notify_observers();
}

Optional<ByteBuffer> BookmarkStore::favicon_png(String const& favicon_hash) const
{
    if (auto favicon = m_favicons.get(favicon_hash); favicon.has_value())
        return *favicon;
    return {};
}

JsonValue BookmarkStore::serialize_items(FaviconReader const& read_favicon) const
{
    JsonArray items;
    items.ensure_capacity(m_items.size());

    for (auto const& item : m_items)
        items.must_append(serialize_bookmark_item(item, read_favicon));

    return items;
}

static void collect_favicon_hashes(ReadonlySpan<BookmarkItem> items, HashTable<String>& hashes)
{
    for (auto const& item : items) {
        if (item.is_bookmark()) {
            if (item.bookmark().favicon_hash.has_value())
                hashes.set(*item.bookmark().favicon_hash);
        } else if (item.is_folder()) {
            collect_favicon_hashes(item.folder().children, hashes);
        }
    }
}

HashTable<String> BookmarkStore::favicon_hashes() const
{
    HashTable<String> hashes;
    collect_favicon_hashes(m_items, hashes);
    return hashes;
}

void BookmarkStore::read_missing_favicons()
{
    for (auto const& hash : favicon_hashes())
        cache_favicon(hash);
}

bool BookmarkStore::cache_favicon(String const& favicon_hash)
{
    if (m_favicons.contains(favicon_hash))
        return false;

    auto favicon = m_favicon_store.favicon_png(favicon_hash);
    if (!favicon.has_value())
        return false;

    m_favicons.set(favicon_hash, favicon.release_value());
    return true;
}

bool BookmarkStore::persist_bookmarks(ReadonlySpan<BookmarkItem> items) const
{
    if (m_load_failed)
        return false;

    // Measure exactly the array sent to the Hub, including JSON escaping, while writing
    // the profile file. Only measure the old tree if this edit is over the limit.
    StringBuilder builder;
    auto root = MUST(JsonObjectSerializer<>::try_create(builder));
    MUST(root.add(VERSION_KEY, 2));
    auto array = MUST(root.add_array(ITEMS_KEY));
    auto start = builder.length() - 1; // Include the opening bracket.
    for (auto const& item : items)
        MUST(array.add(serialize_bookmark_item(item, {})));
    MUST(array.finish());
    auto length = builder.length() - start;
    MUST(root.finish());
    if (length > FFI::MAX_BOOKMARK_TREE_JSON_LENGTH && length > serialize_items().serialized().byte_count())
        return false;

    if (m_bookmarks_path.is_empty())
        return true;
    if (auto result = write_serialized_json_file(m_bookmarks_path, builder.string_view()); result.is_error()) {
        warnln("Unable to persist Ladybird bookmarks: {}", result.error());
        return false;
    }
    return true;
}

struct BookmarkTreeSize {
    size_t depth { 0 };
    size_t count { 0 };
};

static BookmarkTreeSize bookmark_tree_size(ReadonlySpan<BookmarkItem> items)
{
    BookmarkTreeSize size { .count = items.size() };
    for (auto const& item : items) {
        auto children = item.is_folder() ? bookmark_tree_size(item.folder().children) : BookmarkTreeSize {};
        size.depth = max(size.depth, children.depth + 1);
        size.count += children.count;
    }
    return size;
}

// Publish only edits that the Hub can still read. Users with an oversized profile
// can shrink it in steps, so reject only growth beyond a limit.
bool BookmarkStore::commit_items(Vector<BookmarkItem> items)
{
    // One array plus an object and a children array per folder. serde_json rejects
    // the 128th nested container.
    constexpr size_t maximum_depth = 63;
    auto size = bookmark_tree_size(items);
    if (size.depth > maximum_depth || size.count > FFI::MAX_BOOKMARK_ITEMS) {
        auto previous = bookmark_tree_size(m_items);
        if (size.depth > maximum_depth && size.depth > previous.depth)
            return false;
        if (size.count > FFI::MAX_BOOKMARK_ITEMS && size.count > previous.count)
            return false;
    }

    if (!persist_bookmarks(items))
        return false;
    m_items = move(items);
    return true;
}

void BookmarkStore::notify_change(BookmarkChange const& change)
{
    for (auto& observer : m_observers)
        observer.bookmark_changed(change);
}

void BookmarkStore::notify_observers()
{
    for (auto& observer : m_observers)
        observer.bookmarks_changed();
}

void BookmarkStore::add_observer(Badge<BookmarkStoreObserver>, BookmarkStoreObserver& observer)
{
    m_observers.append(observer);
}

void BookmarkStore::remove_observer(Badge<BookmarkStoreObserver>, BookmarkStoreObserver& observer)
{
    auto was_removed = m_observers.remove_first_matching([&](auto const& candidate) {
        return &candidate == &observer;
    });
    VERIFY(was_removed);
}

BookmarkStoreObserver::BookmarkStoreObserver(BookmarkStore& bookmark_store)
    : m_bookmark_store(bookmark_store)
{
    m_bookmark_store->add_observer({}, *this);
}

BookmarkStoreObserver::~BookmarkStoreObserver()
{
    if (m_bookmark_store)
        m_bookmark_store->remove_observer({}, *this);
}

}
