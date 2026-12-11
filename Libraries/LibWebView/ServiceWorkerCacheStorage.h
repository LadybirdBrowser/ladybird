/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibHTTP/Header.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/ServiceWorker/CacheStorageTypes.h>
#include <LibWebCommon/StorageAPI/StorageKey.h>
#include <LibWebCommon/StorageAPI/StorageQuota.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace Web::ServiceWorker {

struct FetchEventRequest;
struct FetchEventResponse;

}

namespace WebView {

// AD-HOC: Registrations and caches are keyed by the network state partition of the clients that use them as well as by
//         their storage key, so that one made under one top-level site is invisible under another.
struct ServiceWorkerPartition {
    Web::StorageAPI::StorageKey storage_key;
    Optional<Utf16String> top_level_site;
    bool has_cross_site_ancestor { false };

    bool operator==(ServiceWorkerPartition const&) const = default;
};

// The name to cache maps of the partitions of a browsing session, and the request response lists that they name. Every
// page and worker of a partition uses the same ones.
class WEBVIEW_API ServiceWorkerCacheStorage {
public:
    // Takes up the name to cache maps that the store has, and writes every change to the store from here on.
    void load_stored_caches(ServiceWorkerCacheStore&);

    // Lets go of the caches of the partitions that match without removing them from the store, and takes up what the
    // store has for those partitions.
    void reload_stored_caches_for_testing(Function<bool(ServiceWorkerPartition const&)> const& matches);

    // Runs the steps for the client, which is of the partition.
    Web::ServiceWorker::CacheStorageResult perform(ServiceWorkerPartition const&, Web::HTML::EnvironmentId const& client, Web::ServiceWorker::CacheStorageRequest const&);
    void client_was_discarded(Web::HTML::EnvironmentId const& client);
    void client_released_cache_objects(Web::HTML::EnvironmentId const& client, ReadonlySpan<Web::ServiceWorker::CacheId>);
    void remove_caches_of_partitions_matching(Function<bool(ServiceWorkerPartition const&)> const& matches);
    void remove_caches_written_since(UnixDateTime);

    // What the partition is charged for its caches and the scripts of its service workers.
    u64 usage(ServiceWorkerPartition const&) const;
    u64 computed_usage_for_testing(ServiceWorkerPartition const&) const;

    // The partitions under one top-level site whose storage keys are of one site, and that all have a cross-site
    // ancestor or all have none, share a pool.
    static bool share_a_pool(ServiceWorkerPartition const&, ServiceWorkerPartition const&);

    // Whether the partition can be charged added_size once removed_size is released, with size_charged_twice of its
    // charge counted once. A change that does not leave it charged more than before is made even over a quota.
    [[nodiscard]] bool fits_the_quotas(ServiceWorkerPartition const&, u64 removed_size, u64 added_size, u64 size_charged_twice = 0) const;

    // The scripts of a partition's service workers count against the same quotas as its caches.
    void charge_scripts(ServiceWorkerPartition const&, u64 size);
    void release_scripts(ServiceWorkerPartition const&, u64 size);

    // What a partition may be charged, what the partitions of a pool may be charged together, and what every partition
    // of a session that keeps its caches in memory may be charged together.
    static constexpr u64 QUOTA_OF_PARTITION = Web::StorageAPI::QUOTA_OF_PARTITION;
    static constexpr u64 QUOTA_OF_POOL = 1 * GiB;
    static constexpr u64 QUOTA_OF_SESSION_IN_MEMORY = 2 * GiB;

    struct Quotas {
        u64 of_partition { QUOTA_OF_PARTITION };
        u64 of_pool { QUOTA_OF_POOL };
        u64 of_session_in_memory { QUOTA_OF_SESSION_IN_MEMORY };
    };
    void set_quotas_for_testing(Quotas quotas) { m_quotas = quotas; }

private:
    // An item of a request response list.
    struct Item {
        // Without the response's body if the store has the body.
        Web::ServiceWorker::CachedRequestResponse request_response;

        // https://fetch.spec.whatwg.org/#concept-response-header-list
        Vector<HTTP::Header> response_header_list;

        Optional<u64> stored_item;
        bool body_is_stored { false };

        // The bytes that the item takes of the quota of its partition.
        u64 charged_size { 0 };
    };

    using RequestResponseList = Vector<Item>;

    // https://w3c.github.io/ServiceWorker/#dfn-name-to-cache-map
    using NameToCacheMap = OrderedHashMap<Utf16String, Web::ServiceWorker::CacheId>;

    // A client, and how many of its Cache objects represent a request response list.
    struct ClientWithCacheObjects {
        Web::HTML::EnvironmentId client;
        size_t count { 0 };
    };

    struct Cache {
        AK_ALLOC_WITH_KMALLOC;

        ServiceWorkerPartition partition;
        RequestResponseList request_response_list;
        UnixDateTime last_write;
        bool is_in_name_to_cache_map { true };
        Vector<ClientWithCacheObjects> clients_with_cache_objects;

        bool list_is_loaded { true };
        u64 charged_size { 0 };
    };

    struct PartitionCaches {
        AK_ALLOC_WITH_KMALLOC;

        ServiceWorkerPartition partition;
        NameToCacheMap name_to_cache_map;

        // What the names of the map and the caches of the partition are charged together.
        u64 charged_size { 0 };
    };

    enum class WithBodies : u8 {
        No,
        Yes,
    };

    static Item item_from(Web::ServiceWorker::FetchEventRequest const&, Web::ServiceWorker::FetchEventResponse const&);
    Web::ServiceWorker::CacheStorageResult perform_name_operation(ServiceWorkerPartition const&, Web::HTML::EnvironmentId const& client, Web::ServiceWorker::CacheStorageNameRequest const&);
    Web::ServiceWorker::CacheStorageResult match(ServiceWorkerPartition const&, Web::ServiceWorker::CacheStorageMatchRequest const&);
    Web::ServiceWorker::CacheStorageResult query(ServiceWorkerPartition const&, Web::ServiceWorker::CacheQueryRequest const&);
    Web::ServiceWorker::CacheStorageResult batch(ServiceWorkerPartition const&, Web::ServiceWorker::CacheBatchRequest const&);
    PartitionCaches& caches_of(ServiceWorkerPartition const&);
    NameToCacheMap& name_to_cache_map_of(ServiceWorkerPartition const&);
    void forget_cache(Web::ServiceWorker::CacheId);
    Cache* cache_of_partition(ServiceWorkerPartition const&, Web::ServiceWorker::CacheId);
    RequestResponseList* request_response_list_of(Web::ServiceWorker::CacheId, Cache&);
    Vector<Web::ServiceWorker::CachedRequestResponse> copies_of(RequestResponseList const&, ReadonlySpan<size_t> indices, WithBodies);
    Vector<Web::ServiceWorker::CachedRequestResponse> copies_for_first_match(RequestResponseList const&, ReadonlySpan<size_t> indices);
    void take_up_stored_caches(Function<bool(ServiceWorkerPartition const&)> const& is_wanted);
    void remove_cache(Web::ServiceWorker::CacheId);
    void remove_stored_request_response_list(Web::ServiceWorker::CacheId);

    struct ChargeOfScripts {
        ServiceWorkerPartition partition;
        u64 charged_size { 0 };
    };

    template<typename Callback>
    void for_each_charge(Callback) const;

    Vector<NonnullOwnPtr<PartitionCaches>> m_name_to_cache_maps;
    Vector<ChargeOfScripts> m_charges_of_scripts;
    HashMap<Web::ServiceWorker::CacheId, NonnullOwnPtr<Cache>> m_caches;
    Web::ServiceWorker::CacheId m_next_cache_id { 0 };
    u64 m_next_item_id { 0 };

    Quotas m_quotas;

    // Null for a session whose caches go when the browser exits. The session owns the store.
    ServiceWorkerCacheStore* m_store { nullptr };
};

}
