/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibHTTP/HeaderList.h>
#include <LibWebView/ServiceWorkerCacheStorage.h>
#include <LibWebView/ServiceWorkerCacheStore.h>

namespace WebView {

using namespace Web::ServiceWorker;

// The Hub does not trust the processes of pages and workers to describe a request as a fetch would have.
static bool is_well_formed(CachedRequest const& request)
{
    return !request.url_list.is_empty();
}

// https://fetch.spec.whatwg.org/#concept-request-url
static URL::URL const& url_of(CachedRequest const& request)
{
    return request.url_list.first();
}

// https://w3c.github.io/ServiceWorker/#request-matches-cached-item-algorithm
static bool request_matches_cached_item(CachedRequest const& request_query, CachedRequest const& request, Vector<HTTP::Header> const* header_list_of_response, CacheQueryParameters options)
{
    // 1. If options["ignoreMethod"] is false and request's method is not `GET`, return false.
    if (!options.ignore_method && request.method != "GET"sv)
        return false;

    // 2. Let queryURL be requestQuery's url.
    auto query_url = url_of(request_query);

    // 3. Let cachedURL be request's url.
    auto cached_url = url_of(request);

    // 4. If options["ignoreSearch"] is true, then:
    if (options.ignore_search) {
        // 1. Set cachedURL's query to the empty string.
        cached_url.set_query(""sv);

        // 2. Set queryURL's query to the empty string.
        query_url.set_query(""sv);
    }

    // 5. If queryURL does not equal cachedURL with the exclude fragment flag set, then return false.
    if (!query_url.equals(cached_url, URL::ExcludeFragment::Yes))
        return false;

    // 6. If response is null, options["ignoreVary"] is true, or response's header list does not contain `Vary`, then
    //    return true.
    if (!header_list_of_response || options.ignore_vary)
        return true;
    auto response_header_list = HTTP::HeaderList::create(*header_list_of_response);
    if (!response_header_list->contains("Vary"sv))
        return true;

    // 7. Let fieldValues be the list containing the elements corresponding to the field-values of the Vary header for
    //    the value of the header with name `Vary`.
    // 8. For each fieldValue in fieldValues:
    auto request_header_list = HTTP::HeaderList::create(request.header_list);
    auto request_query_header_list = HTTP::HeaderList::create(request_query.header_list);
    bool matches = true;
    response_header_list->for_each_vary_header([&](StringView field_value) {
        // 1. If fieldValue matches "*", or the combined value given fieldValue and request's header list does not match
        //    the combined value given fieldValue and requestQuery's header list, then return false.
        if (field_value == "*"sv || request_header_list->get(field_value) != request_query_header_list->get(field_value)) {
            matches = false;
            return IterationDecision::Break;
        }
        return IterationDecision::Continue;
    });

    // 9. Return true.
    return matches;
}

// Items by the URL of their request without its fragment, which is that of every request that Request Matches Cached Item
// matches with them, and when queries can ignore the search, also by that URL without its query.
class ItemsByURL {
public:
    enum class CanIgnoreSearch : u8 {
        No,
        Yes,
    };

    explicit ItemsByURL(CanIgnoreSearch can_ignore_search)
        : m_can_ignore_search(can_ignore_search)
    {
    }

    void add(CachedRequest const& request, size_t index)
    {
        m_items.ensure(key_of(request)).append(index);
        if (m_can_ignore_search == CanIgnoreSearch::Yes)
            m_items_by_url_without_query.ensure(key_without_query_of(request)).append(index);
    }

    // The items that the request can match with the options, in the order that they were added.
    ReadonlySpan<size_t> candidates_for(CachedRequest const& request, CacheQueryParameters options) const
    {
        if (options.ignore_search) {
            VERIFY(m_can_ignore_search == CanIgnoreSearch::Yes);
            auto items = m_items_by_url_without_query.get(key_without_query_of(request));
            return items.has_value() ? items->span() : ReadonlySpan<size_t> {};
        }
        auto items = m_items.get(key_of(request));
        return items.has_value() ? items->span() : ReadonlySpan<size_t> {};
    }

private:
    static String key_of(CachedRequest const& request)
    {
        return url_of(request).serialize(URL::ExcludeFragment::Yes);
    }

    static String key_without_query_of(CachedRequest const& request)
    {
        auto url = url_of(request);
        url.set_query({});
        return url.serialize(URL::ExcludeFragment::Yes);
    }

    CanIgnoreSearch m_can_ignore_search { CanIgnoreSearch::No };
    HashMap<String, Vector<size_t>> m_items;
    HashMap<String, Vector<size_t>> m_items_by_url_without_query;
};

// https://w3c.github.io/ServiceWorker/#query-cache-algorithm
template<typename RequestResponseList>
static Vector<size_t> query_cache(CachedRequest const& request_query, CacheQueryParameters options, RequestResponseList const& storage, ItemsByURL const* storage_by_url = nullptr)
{
    // 1. Let resultList be an empty list.
    Vector<size_t> result_list;

    // 5. For each requestResponse of storage:
    // NB: With an index of storage, only the items that requestQuery can match are checked.
    auto query_item = [&](size_t index) {
        // 1. Let cachedRequest be requestResponse's request.
        // 2. Let cachedResponse be requestResponse's response.
        auto const& cached_request = storage[index].request_response.request;
        auto const& header_list_of_cached_response = storage[index].response_header_list;

        // 3. If Request Matches Cached Item with requestQuery, cachedRequest, cachedResponse, and options returns true,
        //    then:
        //    1. Let requestCopy be a copy of cachedRequest.
        //    2. Let responseCopy be a copy of cachedResponse.
        //    3. Add requestCopy/responseCopy to resultList.
        // NB: resultList holds the indices of the items, from which a caller copies what it needs.
        if (request_matches_cached_item(request_query, cached_request, &header_list_of_cached_response, options))
            result_list.append(index);
    };

    if (storage_by_url) {
        for (auto index : storage_by_url->candidates_for(request_query, options))
            query_item(index);
    } else {
        for (size_t index = 0; index < storage.size(); ++index)
            query_item(index);
    }

    // 6. Return resultList.
    return result_list;
}

static Vector<HTTP::Header> header_list_of(FetchEventResponse const& description)
{
    if (description.type == Web::Fetch::Infrastructure::Response::Type::Error)
        return {};
    // The filter of a filtered response limits its header list.
    return response_of_type(description.type, internal_response_from(description))->header_list()->headers();
}

ServiceWorkerCacheStorage::Item ServiceWorkerCacheStorage::item_from(FetchEventRequest const& request, FetchEventResponse const& response)
{
    return {
        .request_response = {
            .request = {
                .method = request.method,
                .url_list = request.url_list,
                .header_list = request.header_list,
                .description = description_bytes(request),
            },
            .response = {
                .description = description_bytes(response),
                .body = {},
            },
        },
        .response_header_list = header_list_of(response),
        .stored_item = {},
        .body_is_stored = false,
    };
}

static bool is_charged_a_padding(FetchEventResponse const& response)
{
    using Type = Web::Fetch::Infrastructure::Response::Type;
    return first_is_one_of(response.type, Type::Opaque, Type::OpaqueRedirect);
}

static u64 charged_size_of_response(FetchEventResponse const& response, ReadonlyBytes description, Optional<ByteBuffer> const& body)
{
    static constexpr u64 PADDED_SIZE_STEP = 32 * KiB;

    u64 size = description.size() + (body.has_value() ? body->size() : 0);
    if (!is_charged_a_padding(response))
        return size;

    // The usage that a site is told must not tell it the size of a resource of another origin, nor that of the
    // resource's headers and URLs, which the description holds.
    auto padded_size = size + response.padding.value_or(0);
    return (padded_size / PADDED_SIZE_STEP + 1) * PADDED_SIZE_STEP;
}

static u64 charged_size_of_name(Utf16String const& cache_name)
{
    return cache_name.length_in_code_units() * sizeof(char16_t);
}

template<typename Callback>
void ServiceWorkerCacheStorage::for_each_charge(Callback callback) const
{
    for (auto const& caches : m_name_to_cache_maps)
        callback(caches->partition, caches->charged_size);
    for (auto const& charge : m_charges_of_scripts)
        callback(charge.partition, charge.charged_size);
}

u64 ServiceWorkerCacheStorage::usage(ServiceWorkerPartition const& partition) const
{
    u64 usage = 0;
    for_each_charge([&](ServiceWorkerPartition const& charged_partition, u64 charged_size) {
        if (charged_partition == partition)
            usage += charged_size;
    });
    return usage;
}

// The partitions under one top-level site whose storage keys are of one site, and that all have a cross-site ancestor
// or all have none, share a pool.
static bool share_a_pool(ServiceWorkerPartition const& a, ServiceWorkerPartition const& b)
{
    if (a.top_level_site != b.top_level_site || a.has_cross_site_ancestor != b.has_cross_site_ancestor)
        return false;
    return a.storage_key.origin.is_same_site(b.storage_key.origin);
}

bool ServiceWorkerCacheStorage::fits_the_quotas(ServiceWorkerPartition const& partition, u64 removed_size, u64 added_size, u64 size_charged_twice) const
{
    if (added_size <= removed_size)
        return true;
    auto growth = added_size - removed_size;

    u64 usage_of_partition = 0;
    u64 usage_of_pool = 0;
    u64 usage_of_session = 0;
    for_each_charge([&](ServiceWorkerPartition const& charged_partition, u64 charged_size) {
        usage_of_session += charged_size;
        if (share_a_pool(charged_partition, partition))
            usage_of_pool += charged_size;
        if (charged_partition == partition)
            usage_of_partition += charged_size;
    });

    auto has_room = [&](u64 usage, u64 quota) {
        usage -= min(usage, size_charged_twice);
        return usage <= quota && growth <= quota - usage;
    };
    if (!has_room(usage_of_partition, m_quotas.of_partition) || !has_room(usage_of_pool, m_quotas.of_pool))
        return false;

    // A session without a store keeps the caches' bodies and the workers' scripts in the Hub's memory.
    return m_store || has_room(usage_of_session, m_quotas.of_session_in_memory);
}

void ServiceWorkerCacheStorage::charge_scripts(ServiceWorkerPartition const& partition, u64 size)
{
    if (size == 0)
        return;
    auto is_of_partition = [&](ChargeOfScripts const& candidate) { return candidate.partition == partition; };
    auto charge = m_charges_of_scripts.find_if(is_of_partition);
    if (charge != m_charges_of_scripts.end())
        charge->charged_size += size;
    else
        m_charges_of_scripts.append({ partition, size });
}

void ServiceWorkerCacheStorage::release_scripts(ServiceWorkerPartition const& partition, u64 size)
{
    auto index = m_charges_of_scripts.find_first_index_if([&](ChargeOfScripts const& candidate) { return candidate.partition == partition; });
    if (!index.has_value())
        return;
    auto& charge = m_charges_of_scripts[*index];
    charge.charged_size -= min(size, charge.charged_size);
    if (charge.charged_size == 0)
        m_charges_of_scripts.remove(*index);
}

u64 ServiceWorkerCacheStorage::computed_usage_for_testing(ServiceWorkerPartition const& partition) const
{
    u64 usage = 0;
    for (auto const& [cache_id, cache] : m_caches) {
        if (cache->partition == partition)
            usage += cache->charged_size;
    }
    for (auto const& caches : m_name_to_cache_maps) {
        if (caches->partition != partition)
            continue;
        for (auto const& [cache_name, cache_id] : caches->name_to_cache_map)
            usage += charged_size_of_name(cache_name);
    }
    for (auto const& charge : m_charges_of_scripts) {
        if (charge.partition == partition)
            usage += charge.charged_size;
    }
    return usage;
}

static ServiceWorkerPartition partition_of(ServiceWorkerCacheStore::Cache const& stored_cache)
{
    return {
        .storage_key = { .origin = stored_cache.storage_key_origin },
        .top_level_site = stored_cache.top_level_site,
        .has_cross_site_ancestor = stored_cache.has_cross_site_ancestor,
    };
}

void ServiceWorkerCacheStorage::load_stored_caches(ServiceWorkerCacheStore& store)
{
    VERIFY(!m_store);
    VERIFY(m_caches.is_empty());
    m_store = &store;

    // A request response list that lost its entry in a name to cache map stayed in the store for the Cache objects
    // that represented it, which went with the browser that stored it.
    if (auto result = store.delete_items_of_no_cache(); result.is_error())
        warnln("Unable to delete the stored request response lists of the Cache API that have no name: {}", result.error());

    take_up_stored_caches([](ServiceWorkerPartition const&) { return true; });
}

void ServiceWorkerCacheStorage::reload_stored_caches_for_testing(Function<bool(ServiceWorkerPartition const&)> const& matches)
{
    if (!m_store)
        return;
    m_name_to_cache_maps.remove_all_matching([&](auto const& caches) { return matches(caches->partition); });
    m_caches.remove_all_matching([&](auto const&, auto const& cache) { return matches(cache->partition); });
    take_up_stored_caches(matches);
}

void ServiceWorkerCacheStorage::take_up_stored_caches(Function<bool(ServiceWorkerPartition const&)> const& is_wanted)
{
    auto stored = m_store->load_caches();
    if (stored.is_error()) {
        warnln("Unable to load the stored caches of the Cache API: {}", stored.error());
        return;
    }

    m_next_cache_id = max(m_next_cache_id, stored.value().greatest_cache_id);
    m_next_item_id = max(m_next_item_id, stored.value().greatest_item_id);

    for (auto const& stored_cache : stored.value().caches) {
        auto partition = partition_of(stored_cache);
        if (!is_wanted(partition) || m_caches.contains(stored_cache.id))
            continue;

        auto& name_to_cache_map = name_to_cache_map_of(partition);
        if (name_to_cache_map.contains(stored_cache.name))
            continue;
        name_to_cache_map.set(stored_cache.name, stored_cache.id);
        auto charged_size = m_store->charged_size_of_cache(stored_cache.id);
        if (charged_size.is_error())
            warnln("Unable to read what a stored cache of the Cache API is charged: {}", charged_size.error());
        caches_of(partition).charged_size += charged_size_of_name(stored_cache.name) + (charged_size.is_error() ? 0 : charged_size.value());
        m_caches.set(stored_cache.id, make<Cache>(partition, RequestResponseList {}, stored_cache.last_write, true, Vector<ClientWithCacheObjects> {}, false, charged_size.is_error() ? 0 : charged_size.value()));
    }
}

CacheStorageResult ServiceWorkerCacheStorage::perform(ServiceWorkerPartition const& partition, Web::HTML::EnvironmentId const& client, CacheStorageRequest const& request)
{
    return request.operation.visit(
        [&](CacheStorageNameRequest const& request) { return perform_name_operation(partition, client, request); },
        [&](CacheStorageMatchRequest const& request) { return match(partition, request); },
        [&](CacheQueryRequest const& request) { return query(partition, request); },
        [&](CacheBatchRequest const& request) { return batch(partition, request); });
}

ServiceWorkerCacheStorage::PartitionCaches& ServiceWorkerCacheStorage::caches_of(ServiceWorkerPartition const& partition)
{
    for (auto& caches : m_name_to_cache_maps) {
        if (caches->partition == partition)
            return *caches;
    }
    m_name_to_cache_maps.append(make<PartitionCaches>(partition, NameToCacheMap {}));
    return *m_name_to_cache_maps.last();
}

ServiceWorkerCacheStorage::NameToCacheMap& ServiceWorkerCacheStorage::name_to_cache_map_of(ServiceWorkerPartition const& partition)
{
    return caches_of(partition).name_to_cache_map;
}

void ServiceWorkerCacheStorage::forget_cache(CacheId cache_id)
{
    auto cache = m_caches.take(cache_id);
    if (!cache.has_value())
        return;
    for (auto& caches : m_name_to_cache_maps) {
        if (caches->partition == (*cache)->partition)
            caches->charged_size -= (*cache)->charged_size;
    }
}

ServiceWorkerCacheStorage::Cache* ServiceWorkerCacheStorage::cache_of_partition(ServiceWorkerPartition const& partition, CacheId cache_id)
{
    // A process can name only the caches of its own partitions.
    auto cache = m_caches.get(cache_id);
    if (!cache.has_value() || (*cache)->partition != partition)
        return nullptr;
    return *cache;
}

ServiceWorkerCacheStorage::RequestResponseList* ServiceWorkerCacheStorage::request_response_list_of(CacheId cache_id, Cache& cache)
{
    if (!cache.list_is_loaded) {
        // A list that cannot be loaded keeps its stored charge, and is loaded again when it is next used.
        auto items = m_store->load_items(cache_id);
        if (items.is_error()) {
            warnln("Unable to load the stored request response list of a cache of the Cache API: {}", items.error());
            return nullptr;
        }
        cache.list_is_loaded = true;
        u64 charged_size_of_items = 0;
        for (auto const& stored_item : items.value()) {
            auto item = item_from(stored_item.request, stored_item.response);
            item.stored_item = stored_item.id;
            item.body_is_stored = stored_item.has_body;
            item.charged_size = stored_item.charged_size;
            charged_size_of_items += item.charged_size;
            cache.request_response_list.append(move(item));
        }

        // A loaded cache is charged what its items are.
        auto& charged_size_of_partition = caches_of(cache.partition).charged_size;
        charged_size_of_partition = charged_size_of_partition - cache.charged_size + charged_size_of_items;
        cache.charged_size = charged_size_of_items;
    }
    return &cache.request_response_list;
}

Vector<CachedRequestResponse> ServiceWorkerCacheStorage::copies_of(RequestResponseList const& request_response_list, ReadonlySpan<size_t> indices, WithBodies with_bodies)
{
    Vector<CachedRequestResponse> copies;
    copies.ensure_capacity(indices.size());
    for (auto index : indices) {
        auto const& item = request_response_list[index];
        auto const& [request, response] = item.request_response;
        CachedRequestResponse copy {
            .request = request,
            .response = {
                .description = response.description,
                .body = {},
            },
        };
        if (with_bodies == WithBodies::Yes && item.body_is_stored) {
            auto body = m_store->load_body(*item.stored_item);
            if (body.is_error()) {
                warnln("Leaving out a response of the Cache API whose stored body cannot be read: {}", body.error());
                continue;
            }
            copy.response.body = body.release_value();
        } else if (with_bodies == WithBodies::Yes) {
            copy.response.body = response.body;
        }
        copies.unchecked_append(move(copy));
    }
    return copies;
}

// Cache.match() checks the response of every item that matches and resolves with that of the first, so it gets all of
// the items but only the first one's body. Items whose bodies cannot be read are left out until one can.
Vector<CachedRequestResponse> ServiceWorkerCacheStorage::copies_for_first_match(RequestResponseList const& request_response_list, ReadonlySpan<size_t> indices)
{
    for (size_t position = 0; position < indices.size(); ++position) {
        auto copies = copies_of(request_response_list, indices.slice(position, 1), WithBodies::Yes);
        if (copies.is_empty())
            continue;
        copies.extend(copies_of(request_response_list, indices.slice(position + 1), WithBodies::No));
        return copies;
    }
    return {};
}

void ServiceWorkerCacheStorage::remove_stored_request_response_list(CacheId cache_id)
{
    if (!m_store)
        return;
    if (auto result = m_store->delete_items_of_cache(cache_id); result.is_error())
        warnln("Unable to delete the stored request response list of a cache of the Cache API: {}", result.error());
}

void ServiceWorkerCacheStorage::remove_cache(CacheId cache_id)
{
    if (m_store) {
        if (auto result = m_store->delete_cache(cache_id); result.is_error())
            warnln("Unable to delete a stored cache of the Cache API: {}", result.error());
        remove_stored_request_response_list(cache_id);
    }
    forget_cache(cache_id);
}

CacheStorageResult ServiceWorkerCacheStorage::perform_name_operation(ServiceWorkerPartition const& partition, Web::HTML::EnvironmentId const& client, CacheStorageNameRequest const& request)
{
    auto& name_to_cache_map = name_to_cache_map_of(partition);

    switch (request.operation) {
    // https://w3c.github.io/ServiceWorker/#cache-storage-has
    case CacheStorageNameOperation::Has:
        // 2.1. For each key → value of the relevant name to cache map:
        //      1. If cacheName matches key, resolve promise with true and abort these steps.
        // 2.2. Resolve promise with false.
        return name_to_cache_map.contains(request.cache_name);

    // https://w3c.github.io/ServiceWorker/#cache-storage-open
    case CacheStorageNameOperation::Open: {
        // 2.1. For each key → value of the relevant name to cache map:
        //      1. If cacheName matches key, then:
        //         1. Resolve promise with a new Cache object that represents value.
        //         2. Abort these steps.
        auto represented_by_client = [&](CacheId cache_id) {
            auto& clients = m_caches.get(cache_id).value()->clients_with_cache_objects;
            if (auto client_with_objects = clients.find_if([&](auto const& candidate) { return candidate.client == client; }); client_with_objects != clients.end())
                ++client_with_objects->count;
            else
                clients.append({ client, 1 });
        };
        if (auto cache_id = name_to_cache_map.get(request.cache_name); cache_id.has_value()) {
            represented_by_client(*cache_id);
            return CacheStorageOpenedCache { *cache_id };
        }

        // 2.2. Let cache be a new request response list.
        // 2.3. Set the relevant name to cache map[cacheName] to cache. If this cache write operation failed due to
        //      exceeding the granted quota limit, reject promise with a QuotaExceededError and abort
        //      these steps.
        // NB: A cache is charged its name. A cache that the store cannot take is not made, as one that exceeds a limit
        //     would not be.
        if (!fits_the_quotas(partition, 0, charged_size_of_name(request.cache_name)))
            return CacheStorageError::QuotaExceededError;
        auto cache_id = m_next_cache_id + 1;
        auto now = UnixDateTime::now();
        if (m_store) {
            auto result = m_store->put_cache({
                .id = cache_id,
                .storage_key_origin = partition.storage_key.origin,
                .top_level_site = partition.top_level_site,
                .has_cross_site_ancestor = partition.has_cross_site_ancestor,
                .name = request.cache_name,
                .last_write = now,
            });
            if (result.is_error()) {
                warnln("Unable to store a cache of the Cache API: {}", result.error());
                // AD-HOC: A write that the store fails is refused as one that exceeds the quota, as the spec names no
                //         other error for a cache write that fails.
                return CacheStorageError::QuotaExceededError;
            }
        }
        m_next_cache_id = cache_id;
        m_caches.set(cache_id, make<Cache>(partition, RequestResponseList {}, now, true, Vector<ClientWithCacheObjects> {}, true));
        name_to_cache_map.set(request.cache_name, cache_id);
        caches_of(partition).charged_size += charged_size_of_name(request.cache_name);
        represented_by_client(cache_id);

        // 2.4. Resolve promise with a new Cache object that represents cache.
        return CacheStorageOpenedCache { cache_id };
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-delete
    case CacheStorageNameOperation::Delete:
        // 2.1. If cacheExists is false, then:
        //      1. Return false.
        // 2.3. Run the following substeps in parallel:
        //      1. Remove the relevant name to cache map[cacheName].
        //      2. Resolve cacheJobPromise with true.
        // NOTE: After this step, the existing DOM objects (i.e. the currently referenced Cache, Request, and Response
        //       objects) should remain functional.
        // NB: The request response list outlives its name while a client has a Cache object that represents it.
        if (auto cache_id = name_to_cache_map.take(request.cache_name); cache_id.has_value()) {
            auto& cache = *m_caches.get(*cache_id).value();
            cache.is_in_name_to_cache_map = false;
            caches_of(partition).charged_size -= charged_size_of_name(request.cache_name);
            if (m_store) {
                if (auto result = m_store->delete_cache(*cache_id); result.is_error())
                    warnln("Unable to delete a stored cache of the Cache API, which a browser that starts takes up again: {}", result.error());
            }
            if (cache.clients_with_cache_objects.is_empty()) {
                remove_stored_request_response_list(*cache_id);
                forget_cache(*cache_id);
            }
            return true;
        }
        return false;

    // https://w3c.github.io/ServiceWorker/#cache-storage-keys
    case CacheStorageNameOperation::Keys:
        // 2.1. Let cacheKeys be the result of getting the keys of the relevant name to cache map.
        // NOTE: The items in the result ordered set are in the order that their corresponding entry was added to the
        //       name to cache map.
        // 2.2. Resolve promise with cacheKeys.
        return CacheStorageNames { name_to_cache_map.keys() };
    }
    VERIFY_NOT_REACHED();
}

// https://w3c.github.io/ServiceWorker/#cache-matchall
template<typename RequestResponseList>
static Vector<size_t> match_all(RequestResponseList const& request_response_list, Optional<CachedRequest> const& request, CacheQueryParameters options)
{
    // 1. Let responses be an empty list.
    Vector<size_t> responses;

    // 2. If the optional argument request is omitted, then:
    if (!request.has_value()) {
        // 1. For each requestResponse of the relevant request response list:
        //    1. Add a copy of requestResponse's response to responses.
        responses.ensure_capacity(request_response_list.size());
        for (size_t index = 0; index < request_response_list.size(); ++index)
            responses.unchecked_append(index);
        return responses;
    }

    if (request->method != "GET"sv && !options.ignore_method)
        return responses;

    // 3. Else:
    //    1. Let requestResponses be the result of running Query Cache with r and options.
    //    2. For each requestResponse of requestResponses:
    //       1. Add a copy of requestResponse's response to responses.
    return query_cache(*request, options, request_response_list);
}

// https://w3c.github.io/ServiceWorker/#cache-storage-match
CacheStorageResult ServiceWorkerCacheStorage::match(ServiceWorkerPartition const& partition, CacheStorageMatchRequest const& request)
{
    if (!is_well_formed(request.request))
        return CacheStorageError::TypeError;
    auto& name_to_cache_map = name_to_cache_map_of(partition);

    auto first_match = [&](CacheId cache_id) -> Vector<CachedRequestResponse> {
        auto* request_response_list = request_response_list_of(cache_id, *m_caches.get(cache_id).value());
        if (!request_response_list)
            return {};
        auto responses = match_all(*request_response_list, request.request, request.options);
        return copies_for_first_match(*request_response_list, responses);
    };

    // 1. If options["cacheName"] exists, then:
    if (request.cache_name.has_value()) {
        // 1. Return a new promise promise and run the following substeps in parallel:
        //    1. For each cacheName → cache of the relevant name to cache map:
        //       1. If options["cacheName"] matches cacheName, then:
        //          1. Resolve promise with the result of running the algorithm specified in match(request, options)
        //             method of Cache interface with request and options (providing cache as thisArgument to the
        //             [[Call]] internal method of match(request, options).)
        //          2. Abort these steps.
        if (auto cache_id = name_to_cache_map.get(*request.cache_name); cache_id.has_value())
            return CacheStorageItems { first_match(*cache_id) };

        //    2. Resolve promise with undefined.
        return CacheStorageItems {};
    }

    // 2. Else:
    //    1. Let promise be a promise resolved with undefined.
    //    2. For each cacheName → cache of the relevant name to cache map:
    //       1. Set promise to the result of reacting to itself with a fulfillment handler that, when called with
    //          argument response, performs the following substeps:
    //          1. If response is not undefined, return response.
    //          2. Return the result of running the algorithm specified in match(request, options) method of Cache
    //             interface with request and options as the arguments (providing cache as thisArgument to the [[Call]]
    //             internal method of match(request, options).)
    for (auto const& [cache_name, cache_id] : name_to_cache_map) {
        if (auto response = first_match(cache_id); !response.is_empty())
            return CacheStorageItems { move(response) };
    }

    //    3. Return promise.
    return CacheStorageItems {};
}

CacheStorageResult ServiceWorkerCacheStorage::query(ServiceWorkerPartition const& partition, CacheQueryRequest const& request)
{
    auto* cache = cache_of_partition(partition, request.cache);
    if (!cache || (request.request.has_value() && !is_well_formed(*request.request)))
        return CacheStorageError::TypeError;

    auto* request_response_list = request_response_list_of(request.cache, *cache);
    if (!request_response_list)
        return CacheStorageItems {};
    auto items = match_all(*request_response_list, request.request, request.options);

    if (request.kind == CacheQueryKind::FirstMatch)
        return CacheStorageItems { copies_for_first_match(*request_response_list, items) };

    auto with_bodies = request.kind == CacheQueryKind::Keys ? WithBodies::No : WithBodies::Yes;
    return CacheStorageItems { copies_of(*request_response_list, items, with_bodies) };
}

// https://w3c.github.io/ServiceWorker/#batch-cache-operations-algorithm
CacheStorageResult ServiceWorkerCacheStorage::batch(ServiceWorkerPartition const& partition, CacheBatchRequest const& request)
{
    // 1. Let cache be the relevant request response list.
    auto* relevant_cache = cache_of_partition(partition, request.cache);
    if (!relevant_cache)
        return CacheStorageError::TypeError;
    // AD-HOC: A write to a cache whose stored list cannot be read is refused as one that exceeds the quota, as the spec
    //         names no other error for a cache write that fails.
    auto* request_response_list = request_response_list_of(request.cache, *relevant_cache);
    if (!request_response_list)
        return CacheStorageError::QuotaExceededError;
    auto& cache = *request_response_list;

    // 2. Let backupCache be a new request response list that is a copy of cache.
    // 3. Let addedItems be an empty list.
    // 4. Try running the following substeps atomically:
    // NB: Whether an operation throws depends on the operations before it alone, not on cache. So these steps check
    //     every operation before any of them changes cache, which then has nothing to undo.
    struct AddedItem {
        FetchEventRequest request;
        FetchEventResponse response;
        Item item;
        Optional<ByteBuffer> const* body { nullptr };
    };
    Vector<AddedItem> added_items;
    auto ignores_search = [](CacheBatchOperationDescriptor const& operation) { return operation.options.ignore_search; };
    auto can_ignore_search = any_of(request.operations, ignores_search) ? ItemsByURL::CanIgnoreSearch::Yes : ItemsByURL::CanIgnoreSearch::No;
    ItemsByURL added_items_by_url { can_ignore_search };
    for (auto const& operation : request.operations) {
        if (!is_well_formed(operation.request))
            return CacheStorageError::TypeError;

        // 2.1. If operation's type matches neither "delete" nor "put", throw a TypeError.
        // 2.2. If operation's type matches "delete" and operation's response is not null, throw a TypeError.
        if (operation.type == CacheBatchOperationType::Delete && operation.response.has_value())
            return CacheStorageError::TypeError;

        // 2.3. If the result of running Query Cache with operation's request, operation's options, and addedItems is
        //      not empty, throw an "InvalidStateError" DOMException.
        for (auto index : added_items_by_url.candidates_for(operation.request, operation.options)) {
            auto const& added_item = added_items[index].item;
            if (request_matches_cached_item(operation.request, added_item.request_response.request, &added_item.response_header_list, operation.options))
                return CacheStorageError::InvalidStateError;
        }

        if (operation.type == CacheBatchOperationType::Put) {
            // 2.6.1. If operation's response is null, throw a TypeError.
            if (!operation.response.has_value())
                return CacheStorageError::TypeError;

            // 2.6.2. Let r be operation's request's associated request.
            // NB: A cached request is a `GET` request of no client, which has no body.
            auto request_description = request_description_from(operation.request.description);
            auto response_description = response_description_from(operation.response->description);
            if (request_description.is_error() || response_description.is_error())
                return CacheStorageError::TypeError;
            auto r = request_description.release_value();
            r.body = {};
            r.client_id = {};
            r.resulting_client_id = {};
            r.replaces_client_id = {};
            r.navigation_is_preloaded = false;

            // 2.6.3. If r's url's scheme is not one of "http" and "https", throw a TypeError.
            // 2.6.4. If r's method is not `GET`, throw a TypeError.
            if (r.url_list.is_empty() || !r.url_list.first().scheme().is_one_of("http"sv, "https"sv) || r.method != "GET"sv)
                return CacheStorageError::TypeError;

            // NB: A response has its padding from the process that made it. One that comes without is given one here,
            //     which the response then has whenever it is read from the cache.
            if (is_charged_a_padding(response_description.value()) && !response_description.value().padding.has_value())
                response_description.value().padding = Web::Fetch::Infrastructure::Response::draw_padding();

            // 2.6.10. Append operation's request/operation's response to addedItems.
            auto item = item_from(r, response_description.value());
            item.charged_size = item.request_response.request.description.size() + charged_size_of_response(response_description.value(), item.request_response.response.description, operation.response->body);
            added_items_by_url.add(item.request_response.request, added_items.size());
            added_items.append({
                .request = move(r),
                .response = response_description.release_value(),
                .item = move(item),
                .body = &operation.response->body,
            });
        }
    }

    // 1. Let resultList be an empty list.
    // AD-HOC: The result is whether a "delete" operation removed an item, which is what Cache.delete() resolves with.
    //         The steps append to resultList for every operation, so delete() would always resolve with true.
    //         https://github.com/w3c/ServiceWorker/issues/1677
    Vector<bool> is_removed;
    is_removed.resize(cache.size());
    bool removed_any_items = false;
    auto remove_items = [&](Vector<size_t> const& indices) {
        for (auto index : indices)
            is_removed[index] = true;
        removed_any_items |= !indices.is_empty();
    };

    // NB: cache stays as it is until every operation has been queried.
    ItemsByURL cache_by_url { can_ignore_search };
    for (size_t index = 0; index < cache.size(); ++index)
        cache_by_url.add(cache[index].request_response.request, index);

    // 2. For each operation in operations:
    size_t added_item_index = 0;
    for (auto const& operation : request.operations) {
        // 4. Let requestResponses be an empty list.
        // 5. If operation's type matches "delete", then:
        if (operation.type == CacheBatchOperationType::Delete) {
            // 1. Set requestResponses to the result of running Query Cache with operation's request and operation's
            //    options.
            // 2. For each requestResponse in requestResponses:
            //    1. Remove the item whose value matches requestResponse from cache.
            remove_items(query_cache(operation.request, operation.options, cache, &cache_by_url));
        }
        // 6. Else if operation's type matches "put", then:
        else {
            // 5. If operation's options is not null, throw a TypeError.
            // NB: The options of a "put" operation are not read.
            // 6. Set requestResponses to the result of running Query Cache with operation's request.
            // 7. For each requestResponse of requestResponses:
            //    1. Remove the item whose value matches requestResponse from cache.
            remove_items(query_cache(added_items[added_item_index++].item.request_response.request, {}, cache, &cache_by_url));

            // 8. Append operation's request/operation's response to cache.
            // 9. If the cache write operation in the previous two steps failed due to exceeding the granted quota
            //    limit, throw a QuotaExceededError.
            // NB: The items are removed and appended below.
        }

        // 7. Append operation's request/operation's response to resultList.
    }

    // NB: A batch that neither removes nor adds an item, such as the deletion of an item that is not there, is not a
    //     write.
    if (added_items.is_empty() && !removed_any_items)
        return false;

    u64 removed_size = 0;
    for (size_t index = 0; index < cache.size(); ++index) {
        if (is_removed[index])
            removed_size += cache[index].charged_size;
    }
    u64 added_size = 0;
    for (auto const& added_item : added_items)
        added_size += added_item.item.charged_size;
    if (!fits_the_quotas(partition, removed_size, added_size))
        return CacheStorageError::QuotaExceededError;

    // NB: The store takes the whole change before cache changes, or none of it.
    auto now = UnixDateTime::now();
    if (m_store) {
        Vector<ServiceWorkerCacheStore::ItemId> removed_stored_items;
        for (size_t index = 0; index < cache.size(); ++index) {
            if (is_removed[index] && cache[index].stored_item.has_value())
                removed_stored_items.append(*cache[index].stored_item);
        }

        Vector<ServiceWorkerCacheStore::NewItem> new_items;
        new_items.ensure_capacity(added_items.size());
        auto item_id = m_next_item_id;
        for (auto const& added_item : added_items) {
            new_items.unchecked_append({
                .id = ++item_id,
                .request = added_item.request,
                .response = added_item.response,
                .body = added_item.body->map([](auto const& body) { return body.bytes(); }),
                .charged_size = added_item.item.charged_size,
            });
        }

        if (auto result = m_store->change_items(request.cache, removed_stored_items, new_items, now); result.is_error()) {
            warnln("Unable to store a change of a cache of the Cache API: {}", result.error());
            // AD-HOC: A write that the store fails is refused as one that exceeds the quota, as the spec names no
            //         other error for a cache write that fails.
            return CacheStorageError::QuotaExceededError;
        }
    }

    relevant_cache->last_write = now;
    relevant_cache->charged_size = relevant_cache->charged_size - removed_size + added_size;
    auto& charged_size_of_partition = caches_of(partition).charged_size;
    charged_size_of_partition = charged_size_of_partition - removed_size + added_size;

    if (removed_any_items) {
        size_t kept_items = 0;
        for (size_t index = 0; index < cache.size(); ++index) {
            if (is_removed[index])
                continue;
            if (kept_items != index)
                cache[kept_items] = move(cache[index]);
            ++kept_items;
        }
        cache.shrink(kept_items);
    }

    for (auto& added_item : added_items) {
        // NB: The store has the item under the next id, with the body of its response.
        auto item = move(added_item.item);
        if (m_store) {
            item.stored_item = ++m_next_item_id;
            item.body_is_stored = added_item.body->has_value();
        } else {
            item.request_response.response.body = *added_item.body;
        }
        cache.append(move(item));
    }

    // 3. Return resultList.
    return removed_any_items;
}

void ServiceWorkerCacheStorage::client_released_cache_objects(Web::HTML::EnvironmentId const& client, ReadonlySpan<CacheId> caches)
{
    for (auto cache_id : caches) {
        auto cache = m_caches.get(cache_id);
        if (!cache.has_value())
            continue;
        auto& clients = (*cache)->clients_with_cache_objects;
        auto index = clients.find_first_index_if([&](auto const& candidate) { return candidate.client == client; });
        if (!index.has_value())
            continue;
        if (--clients[*index].count > 0)
            continue;
        clients.remove(*index);
        if (!(*cache)->is_in_name_to_cache_map && clients.is_empty()) {
            remove_stored_request_response_list(cache_id);
            forget_cache(cache_id);
        }
    }
}

void ServiceWorkerCacheStorage::client_was_discarded(Web::HTML::EnvironmentId const& client)
{
    Vector<CacheId> unrepresented_caches;
    for (auto& [cache_id, cache] : m_caches) {
        cache->clients_with_cache_objects.remove_all_matching([&](auto const& candidate) { return candidate.client == client; });
        if (!cache->is_in_name_to_cache_map && cache->clients_with_cache_objects.is_empty())
            unrepresented_caches.append(cache_id);
    }
    for (auto cache_id : unrepresented_caches) {
        remove_stored_request_response_list(cache_id);
        forget_cache(cache_id);
    }
}

void ServiceWorkerCacheStorage::remove_caches_of_partitions_matching(Function<bool(ServiceWorkerPartition const&)> const& matches)
{
    Vector<CacheId> removed_caches;
    for (auto const& [cache_id, cache] : m_caches) {
        if (matches(cache->partition))
            removed_caches.append(cache_id);
    }
    for (auto cache_id : removed_caches)
        remove_cache(cache_id);
    m_name_to_cache_maps.remove_all_matching([&](auto const& caches) { return matches(caches->partition); });
}

void ServiceWorkerCacheStorage::remove_caches_written_since(UnixDateTime since)
{
    Vector<CacheId> removed_caches;
    for (auto const& [cache_id, cache] : m_caches) {
        if (cache->last_write >= since)
            removed_caches.append(cache_id);
    }
    for (auto cache_id : removed_caches)
        remove_cache(cache_id);
    for (auto& caches : m_name_to_cache_maps) {
        caches->name_to_cache_map.remove_all_matching([&](auto const& cache_name, auto const& cache_id) {
            if (!removed_caches.contains_slow(cache_id))
                return false;
            caches->charged_size -= charged_size_of_name(cache_name);
            return true;
        });
    }
}

}
