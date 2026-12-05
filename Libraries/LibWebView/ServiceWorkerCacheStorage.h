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
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/ServiceWorker/CacheStorageTypes.h>
#include <LibWebCommon/StorageAPI/StorageKey.h>
#include <LibWebView/Export.h>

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
    Web::ServiceWorker::CacheStorageResult perform(ServiceWorkerPartition const&, Web::HTML::EnvironmentId const& client, Web::ServiceWorker::CacheStorageRequest const&);
    void client_was_discarded(Web::HTML::EnvironmentId const& client);
    void client_released_cache_objects(Web::HTML::EnvironmentId const& client, ReadonlySpan<Web::ServiceWorker::CacheId>);
    void remove_caches_of_partitions_matching(Function<bool(ServiceWorkerPartition const&)> const& matches);
    void remove_caches_written_since(UnixDateTime);

private:
    using RequestResponseList = Vector<Web::ServiceWorker::CachedRequestResponse>;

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
    };

    struct PartitionCaches {
        AK_ALLOC_WITH_KMALLOC;

        ServiceWorkerPartition partition;
        NameToCacheMap name_to_cache_map;
    };

    Web::ServiceWorker::CacheStorageResult perform_name_operation(ServiceWorkerPartition const&, Web::HTML::EnvironmentId const& client, Web::ServiceWorker::CacheStorageNameRequest const&);
    Web::ServiceWorker::CacheStorageResult match(ServiceWorkerPartition const&, Web::ServiceWorker::CacheStorageMatchRequest const&);
    Web::ServiceWorker::CacheStorageResult query(ServiceWorkerPartition const&, Web::ServiceWorker::CacheQueryRequest const&);
    Web::ServiceWorker::CacheStorageResult batch(ServiceWorkerPartition const&, Web::ServiceWorker::CacheBatchRequest const&);
    NameToCacheMap& name_to_cache_map_of(ServiceWorkerPartition const&);
    RequestResponseList* request_response_list(ServiceWorkerPartition const&, Web::ServiceWorker::CacheId);

    Vector<NonnullOwnPtr<PartitionCaches>> m_name_to_cache_maps;
    HashMap<Web::ServiceWorker::CacheId, NonnullOwnPtr<Cache>> m_caches;
    Web::ServiceWorker::CacheId m_next_cache_id { 0 };
};

}
