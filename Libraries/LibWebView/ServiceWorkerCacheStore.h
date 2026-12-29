/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibDatabase/Database.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibRequests/CacheSizes.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/ServiceWorker/CacheStorageTypes.h>
#include <LibWebView/Export.h>
#include <LibWebView/ServiceWorkerStoredFiles.h>

namespace WebView {

// The name to cache maps of a browsing session and their request response lists, as they outlive the browser in the
// browsing database of the session's profile. The session's ServiceWorkerCacheStorage decides what is stored, and when.
class WEBVIEW_API ServiceWorkerCacheStore {
    AK_MAKE_NONCOPYABLE(ServiceWorkerCacheStore);
    AK_MAKE_NONMOVABLE(ServiceWorkerCacheStore);

public:
    AK_ALLOC_WITH_KMALLOC;

    // The tables are part of the schema that ServiceWorkerStore::migrate_schema() gives the database. The bodies of
    // the responses are files in the directory, or are kept in memory without one.
    static ErrorOr<NonnullOwnPtr<ServiceWorkerCacheStore>> create(Database::Database&, Optional<ByteString> directory = {});

    using ItemId = u64;

    // https://w3c.github.io/ServiceWorker/#dfn-name-to-cache-map
    struct Cache {
        Web::ServiceWorker::CacheId id { 0 };
        URL::Origin storage_key_origin;
        Optional<Utf16String> top_level_site;
        bool has_cross_site_ancestor { false };
        Utf16String name;
        UnixDateTime last_write;
    };

    struct StoredCaches {
        // The entries of each name to cache map, in the order that they were added in.
        Vector<Cache> caches;
        // The greatest ids that any row has.
        Web::ServiceWorker::CacheId greatest_cache_id { 0 };
        ItemId greatest_item_id { 0 };
    };

    ErrorOr<StoredCaches> load_caches();

    // https://w3c.github.io/ServiceWorker/#dfn-request-response-list
    struct Item {
        ItemId id { 0 };
        Web::ServiceWorker::FetchEventRequest request;
        Web::ServiceWorker::FetchEventResponse response;
        bool has_body { false };
        u64 charged_size { 0 };
    };

    ErrorOr<Vector<Item>> load_items(Web::ServiceWorker::CacheId);

    ErrorOr<u64> charged_size_of_cache(Web::ServiceWorker::CacheId);

    ErrorOr<ByteBuffer> load_body(ItemId);

    ErrorOr<void> put_cache(Cache const&);

    // Removes the cache's entry from its name to cache map. The request response list stays.
    ErrorOr<void> delete_cache(Web::ServiceWorker::CacheId);

    // A Cache object can still change its entries after the cache has lost its name
    // and its row in ServiceWorkerCaches. The live cache still knows its storage key.
    struct CacheMetadata {
        String storage_key;
        UnixDateTime last_write;
    };
    ErrorOr<void> delete_items_of_cache(Web::ServiceWorker::CacheId, CacheMetadata const&);
    ErrorOr<void> delete_caches_and_items(HashMap<Web::ServiceWorker::CacheId, CacheMetadata> const&);
    ErrorOr<void> remove_pending_files(UnixDateTime since, Function<bool(URL::Origin const&)> const& matches = {});

    enum class IncludeNamedCaches {
        No,
        Yes,
    };
    ErrorOr<HashMap<Web::ServiceWorker::CacheId, CacheMetadata>> load_cache_metadata(IncludeNamedCaches);
    ErrorOr<void> delete_items_of_no_cache();

    struct NewItem {
        ItemId id { 0 };
        Web::ServiceWorker::FetchEventRequest const& request;
        Web::ServiceWorker::FetchEventResponse const& response;
        Optional<ReadonlyBytes> body;
        u64 charged_size { 0 };
    };

    // Removes the items from the cache's request response list and appends the new ones to it, all or none of them.
    ErrorOr<void> change_items(Web::ServiceWorker::CacheId, ReadonlySpan<ItemId> removed_items, ReadonlySpan<NewItem> new_items, CacheMetadata const&);

    Requests::CacheSizes estimate_size_written_since(UnixDateTime) const;

private:
    struct Statements {
        PendingFileRemovals pending_file_removals;
        Database::StatementID select_caches { 0 };
        Database::StatementID select_greatest_cache_id { 0 };
        Database::StatementID select_greatest_item_id { 0 };
        Database::StatementID select_items { 0 };
        Database::StatementID select_charged_size_of_cache { 0 };
        Database::StatementID select_body_size { 0 };
        Database::StatementID select_items_with_bodies { 0 };
        Database::StatementID select_item_with_body { 0 };
        Database::StatementID select_items_with_bodies_of_cache { 0 };
        Database::StatementID select_cache_metadata { 0 };
        Database::StatementID save_unnamed_cache { 0 };
        Database::StatementID put_cache { 0 };
        Database::StatementID set_last_write { 0 };
        Database::StatementID set_unnamed_last_write { 0 };
        Database::StatementID put_item { 0 };
        Database::StatementID delete_item { 0 };
        Database::StatementID delete_cache { 0 };
        Database::StatementID delete_items_of_cache { 0 };
        Database::StatementID delete_unnamed_cache { 0 };
        Database::StatementID estimate_size_written_since { 0 };
    };

    ServiceWorkerCacheStore(NonnullRefPtr<Database::Database>, Statements, NonnullOwnPtr<ServiceWorkerStoredFiles> body_files);

    ErrorOr<void> remove_body_files_that_no_item_names();

    ErrorOr<void> delete_items_in_transaction(Web::ServiceWorker::CacheId, CacheMetadata const&, Vector<i64>* files_to_remove = nullptr);
    Database::Database::OnResult queue_body_removals(CacheMetadata const&, Vector<i64>* files_to_remove);

    NonnullRefPtr<Database::Database> m_database;
    Statements m_statements;

    NonnullOwnPtr<ServiceWorkerStoredFiles> m_body_files;
    ItemId m_greatest_item_id { 0 };
};

}
