/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/JsonValue.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibURL/URL.h>
#include <LibWebView/Forward.h>

namespace WebView {

struct BookmarkItem {
    struct Bookmark {
        URL::URL url;
        Optional<String> title;
        Optional<String> favicon_hash;
        bool favicon_is_site_fallback { false };
    };

    struct Folder {
        Optional<String> title;
        Vector<BookmarkItem> children;
    };

    String id;
    UnixDateTime date_added;
    UnixDateTime last_modified;
    Variant<Bookmark, Folder> data;

    bool is_bookmark() const { return data.has<Bookmark>(); }
    bool is_folder() const { return data.has<Folder>(); }

    Bookmark const& bookmark() const { return data.get<Bookmark>(); }
    Bookmark& bookmark() { return data.get<Bookmark>(); }

    Folder const& folder() const { return data.get<Folder>(); }
    Folder& folder() { return data.get<Folder>(); }
};

struct BookmarkPosition {
    Optional<String> parent_id;
    size_t index { 0 };

    bool operator==(BookmarkPosition const&) const = default;
};

struct BookmarkChange {
    enum class Kind {
        Created,
        Changed,
        Moved,
        Removed,
    };

    Kind kind;
    BookmarkItem const& item;
    BookmarkPosition position {};
    BookmarkPosition old_position {};
    bool title_changed { false };
    bool url_changed { false };
};

class WEBVIEW_API BookmarkStoreObserver {
public:
    explicit BookmarkStoreObserver(BookmarkStore&);
    virtual ~BookmarkStoreObserver();

    virtual void bookmarks_changed() { }
    virtual void bookmark_changed(BookmarkChange const&) { }

private:
    WeakPtr<BookmarkStore> m_bookmark_store;
};

class WEBVIEW_API BookmarkStore : public Weakable<BookmarkStore> {
public:
    AK_ALLOC_WITH_KMALLOC;

    static BookmarkStore create(ByteString bookmarks_path, FaviconStore&);
    static BookmarkStore create_transient(JsonArray const&, FaviconStore&);

    Vector<BookmarkItem> const& root_items() const { return m_items; }

    bool is_bookmarked(URL::URL const&, URL::ExcludeFragment = URL::ExcludeFragment::No) const;

    Optional<BookmarkItem const&> find_bookmark_by_url(URL::URL const&) const;
    Optional<BookmarkItem const&> find_item_by_id(StringView id, BookmarkPosition* = nullptr) const;

    bool import_items(JsonArray const& items_array);

    Optional<String> add_bookmark(URL::URL url, Optional<String> title, Optional<String> favicon_hash, Optional<String const&> target_folder_id = {}, bool favicon_is_site_fallback = false, Optional<size_t> index = {});
    Optional<String> add_folder(Optional<String> title, Optional<String const&> target_folder_id = {}, Optional<size_t> index = {}, Vector<BookmarkItem::Bookmark> bookmarks = {});
    Optional<String> try_insert_item(BookmarkItem, Optional<String const&> target_folder_id, Optional<size_t> index, size_t maximum_serialized_bytes, bool* limit_exceeded = nullptr);
    bool can_replace_item(BookmarkItem const&, size_t maximum_serialized_bytes) const;

    // The folder picker can be open while an extension moves the item.
    struct FolderChange {
        Optional<String> original;
        Optional<String> selected;
    };
    bool edit_bookmark(StringView id, URL::URL url, Optional<String> title, Optional<String> favicon_hash, bool favicon_is_site_fallback = false, FolderChange = {}, Optional<UnixDateTime> last_modified = {});
    bool edit_folder(StringView id, Optional<String> title, FolderChange = {}, Optional<UnixDateTime> last_modified = {});

    // Moved items stay in the order they are given in. The index is one into the target folder as it was before the move.
    bool move_item(String const& id, Optional<String const&> target_folder_id, size_t index, Optional<size_t> maximum_serialized_bytes = {});
    bool move_items(ReadonlySpan<String> ids, Optional<String const&> target_folder_id, size_t index, Optional<size_t> maximum_serialized_bytes = {});
    bool remove_item(String const& id, Optional<size_t> maximum_serialized_bytes = {}, bool* size_limit_exceeded = nullptr);
    bool remove_items(ReadonlySpan<String> ids, Optional<size_t> maximum_serialized_bytes = {}, bool* size_limit_exceeded = nullptr);

    void update_favicon(URL::URL const& page_url, String const& favicon_hash, Optional<URL::URL const&> icon_url, ReadonlySpan<URL::URL> redirect_sources);
    Optional<ByteBuffer> favicon_png(String const& favicon_hash) const;

    using FaviconReader = Function<Optional<ByteBuffer>(String const& favicon_hash)>;
    JsonValue serialize_items(FaviconReader const& read_favicon = {}) const;
    HashTable<String> favicon_hashes() const;

    void add_observer(Badge<BookmarkStoreObserver>, BookmarkStoreObserver&);
    void remove_observer(Badge<BookmarkStoreObserver>, BookmarkStoreObserver&);

private:
    BookmarkStore(ByteString bookmarks_path, FaviconStore&);

    void load_items(JsonArray const&);
    void read_missing_favicons();
    bool cache_favicon(String const& favicon_hash);

    JsonValue serialize_store() const;
    bool persist_bookmarks();
    bool commit_items(Vector<BookmarkItem>);
    struct EditedFields {
        bool title { false };
        bool url { false };
        bool persist_unchanged { false };
    };
    bool commit_edit(Vector<BookmarkItem>, BookmarkItem const&, EditedFields, BookmarkPosition const&, FolderChange const&);
    bool commit_move(Vector<BookmarkItem>, ReadonlySpan<String> ids, Optional<String const&> target_folder_id, size_t index, EditedFields, Optional<size_t> maximum_serialized_bytes = {});
    void notify_edit(BookmarkItem const&, EditedFields);
    BookmarkItem create_bookmark(BookmarkItem::Bookmark, UnixDateTime);
    Optional<String> insert_item(BookmarkItem, Optional<String const&> target_folder_id, Optional<size_t> index);
    void notify_change(BookmarkChange const&);
    void notify_observers();

    ByteString m_bookmarks_path;
    bool m_load_failed { false };
    Vector<BookmarkItem> m_items;

    FaviconStore& m_favicon_store;
    HashMap<String, ByteBuffer> m_favicons;

    Vector<BookmarkStoreObserver&> m_observers;
};

}
