/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Base64.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/NumericLimits.h>
#include <AK/Random.h>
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

// Items are found by their IDs, so an item gets a new one if an item before it has the same. An empty ID is replaced as
// well, since it stands for the bookmarks bar where the user chooses a folder.
static void make_ids_unique(Vector<BookmarkItem>& items, HashTable<String>& seen_ids)
{
    for (auto& item : items) {
        if (item.id.is_empty() || seen_ids.set(item.id) != HashSetResult::InsertedNewEntry) {
            item.id = generate_random_uuid();
            seen_ids.set(item.id);
        }
        if (item.is_folder())
            make_ids_unique(item.folder().children, seen_ids);
    }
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
        store.persist_bookmarks();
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
    else
        store.m_load_failed = true;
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
    HashTable<String> ids;
    make_ids_unique(m_items, ids);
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

static JsonValue serialize_bookmark_items(ReadonlySpan<BookmarkItem> items, BookmarkStore::FaviconReader const& read_favicon)
{
    JsonArray serialized;
    serialized.ensure_capacity(items.size());
    for (auto const& item : items)
        serialized.must_append(serialize_bookmark_item(item, read_favicon));
    return serialized;
}

static size_t count_bookmark_items(ReadonlySpan<BookmarkItem> items)
{
    size_t count = 0;
    for (auto const& item : items) {
        ++count;
        if (item.is_folder())
            count += count_bookmark_items(item.folder().children);
    }
    return count;
}

// dateGroupModified includes changes to descendant folders as well as direct children.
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

Optional<String> BookmarkStore::try_insert_item(BookmarkItem item, Optional<String const&> target_folder_id, Optional<size_t> index, size_t maximum_serialized_bytes, bool* limit_exceeded)
{
    auto items = m_items;
    auto& folder = find_target_folder(items, target_folder_id);
    auto at = min(index.value_or(folder.size()), folder.size());
    folder.insert(at, item);
    if (&folder != &items) {
        HashTable<String> changed_folders;
        changed_folders.set(*target_folder_id);
        update_folder_dates(items, changed_folders, folder[at].last_modified);
    }
    if (count_bookmark_items(items) > FFI::MAX_BOOKMARK_ITEMS) {
        if (limit_exceeded)
            *limit_exceeded = true;
        return {};
    }
    if (serialize_bookmark_items(items, {}).serialized().byte_count() > maximum_serialized_bytes) {
        if (limit_exceeded)
            *limit_exceeded = true;
        return {};
    }
    return insert_item(move(item), target_folder_id, index);
}

bool BookmarkStore::can_replace_item(BookmarkItem const& replacement, size_t maximum_serialized_bytes) const
{
    auto items = m_items;
    auto item = find_item_by_id_impl(items, replacement.id);
    if (!item.has_value())
        return false;
    *item = replacement;
    return serialize_bookmark_items(items, {}).serialized().byte_count() <= maximum_serialized_bytes;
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

    HashTable<String> ids;
    make_ids_unique(items, ids);
    if (!commit_items(move(items)))
        return false;

    read_missing_favicons();
    notify_change({ BookmarkChange::Kind::Created, m_items.last(), { {}, m_items.size() - 1 } });
    notify_observers();
    return true;
}

bool BookmarkStore::edit_bookmark(StringView id, URL::URL url, Optional<String> title, Optional<String> favicon_hash, bool favicon_is_site_fallback, FolderChange folder_change, Optional<UnixDateTime> last_modified)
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
    item->last_modified = last_modified.value_or(UnixDateTime::now());

    return commit_edit(move(items), *item, { title_changed, url_changed, true }, position, folder_change);
}

bool BookmarkStore::edit_folder(StringView id, Optional<String> title, FolderChange folder_change, Optional<UnixDateTime> last_modified)
{
    auto items = m_items;
    BookmarkPosition position;
    auto item = find_item_by_id_impl(items, id, &position);
    if (!item.has_value() || !item->is_folder())
        return false;

    bool title_changed = item->folder().title != title;
    item->folder().title = move(title);
    item->last_modified = last_modified.value_or(UnixDateTime::now());

    return commit_edit(move(items), *item, { .title = title_changed }, position, folder_change);
}

bool BookmarkStore::commit_edit(Vector<BookmarkItem> items, BookmarkItem const& item, EditedFields fields, BookmarkPosition const& position, FolderChange const& folder_change)
{
    // Only move the item if the user changed folders and it isn't already where they want it.
    if (folder_change.original != folder_change.selected && position.parent_id != folder_change.selected)
        return commit_move(move(items), { &item.id, 1 }, folder_change.selected, NumericLimits<size_t>::max(), fields);

    if (!fields.title && !fields.url && !fields.persist_unchanged)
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

bool BookmarkStore::remove_item(String const& id, Optional<size_t> maximum_serialized_bytes, bool* size_limit_exceeded)
{
    return remove_items({ &id, 1 }, maximum_serialized_bytes, size_limit_exceeded);
}

bool BookmarkStore::remove_items(ReadonlySpan<String> ids, Optional<size_t> maximum_serialized_bytes, bool* size_limit_exceeded)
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

    if (maximum_serialized_bytes.has_value()) {
        if (serialize_bookmark_items(items, {}).serialized().byte_count() > *maximum_serialized_bytes) {
            if (size_limit_exceeded)
                *size_limit_exceeded = true;
            return false;
        }
    }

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

bool BookmarkStore::move_item(String const& id, Optional<String const&> target_folder_id, size_t index, Optional<size_t> maximum_serialized_bytes)
{
    return move_items({ &id, 1 }, target_folder_id, index, maximum_serialized_bytes);
}

bool BookmarkStore::move_items(ReadonlySpan<String> ids, Optional<String const&> target_folder_id, size_t index, Optional<size_t> maximum_serialized_bytes)
{
    return commit_move(m_items, ids, target_folder_id, index, {}, maximum_serialized_bytes);
}

bool BookmarkStore::commit_move(Vector<BookmarkItem> items, ReadonlySpan<String> ids, Optional<String const&> target_folder_id, size_t index, EditedFields fields, Optional<size_t> maximum_serialized_bytes)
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

    if (maximum_serialized_bytes.has_value() && serialize_bookmark_items(items, {}).serialized().byte_count() > *maximum_serialized_bytes)
        return false;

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
    bool had_favicon_reference = false;
    HashMap<String, bool> changed_bookmarks;
    for_each_bookmark(m_items, [&](BookmarkItem const& item) {
        auto const& bookmark = item.bookmark();
        had_favicon_reference |= bookmark.favicon_hash == favicon_hash;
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

    if (bookmarks_changed || (favicon_became_available && had_favicon_reference))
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
    return serialize_bookmark_items(m_items, read_favicon);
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

JsonValue BookmarkStore::serialize_store() const
{
    JsonObject root;
    root.set(VERSION_KEY, 2);
    root.set(ITEMS_KEY, serialize_items());
    return root;
}

bool BookmarkStore::persist_bookmarks()
{
    if (m_load_failed)
        return false;
    if (m_bookmarks_path.is_empty())
        return true;
    if (auto result = write_json_file(m_bookmarks_path, serialize_store()); result.is_error()) {
        warnln("Unable to persist Ladybird bookmarks: {}", result.error());
        return false;
    }
    return true;
}

// Write the new tree before publishing the edit to observers. If the atomic replacement
// fails, keep the old tree, including the dates and positions of every affected folder.
bool BookmarkStore::commit_items(Vector<BookmarkItem> items)
{
    swap(m_items, items);
    if (persist_bookmarks())
        return true;
    swap(m_items, items);
    return false;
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
