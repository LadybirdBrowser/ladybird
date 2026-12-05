/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibHTTP/HeaderList.h>
#include <LibWebView/ServiceWorkerCacheStorage.h>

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
static bool request_matches_cached_item(CachedRequest const& request_query, CachedRequest const& request, CachedResponse const* response, CacheQueryParameters options)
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
    if (!response || options.ignore_vary)
        return true;
    auto response_header_list = HTTP::HeaderList::create(response->filtered_header_list);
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

// https://w3c.github.io/ServiceWorker/#query-cache-algorithm
static Vector<size_t> query_cache(CachedRequest const& request_query, CacheQueryParameters options, Vector<CachedRequestResponse> const& storage)
{
    // 1. Let resultList be an empty list.
    Vector<size_t> result_list;

    // 5. For each requestResponse of storage:
    for (size_t index = 0; index < storage.size(); ++index) {
        // 1. Let cachedRequest be requestResponse's request.
        // 2. Let cachedResponse be requestResponse's response.
        auto const& [cached_request, cached_response] = storage[index];

        // 3. If Request Matches Cached Item with requestQuery, cachedRequest, cachedResponse, and options returns true,
        //    then:
        //    1. Let requestCopy be a copy of cachedRequest.
        //    2. Let responseCopy be a copy of cachedResponse.
        //    3. Add requestCopy/responseCopy to resultList.
        // NB: resultList holds the indices of the items, from which a caller copies what it needs.
        if (request_matches_cached_item(request_query, cached_request, &cached_response, options))
            result_list.append(index);
    }

    // 6. Return resultList.
    return result_list;
}

CacheStorageResult ServiceWorkerCacheStorage::perform(ServiceWorkerPartition const& partition, Web::HTML::EnvironmentId const& client, CacheStorageRequest const& request)
{
    return request.operation.visit(
        [&](CacheStorageNameRequest const& request) { return perform_name_operation(partition, client, request); },
        [&](CacheStorageMatchRequest const& request) { return match(partition, request); },
        [&](CacheQueryRequest const& request) { return query(partition, request); },
        [&](CacheBatchRequest const& request) { return batch(partition, request); });
}

ServiceWorkerCacheStorage::NameToCacheMap& ServiceWorkerCacheStorage::name_to_cache_map_of(ServiceWorkerPartition const& partition)
{
    // FIXME: Store the name to cache maps. They are held in memory and go when the browser exits, unlike the
    //        registrations of their partition.
    for (auto& caches : m_name_to_cache_maps) {
        if (caches->partition == partition)
            return caches->name_to_cache_map;
    }
    m_name_to_cache_maps.append(make<PartitionCaches>(partition, NameToCacheMap {}));
    return m_name_to_cache_maps.last()->name_to_cache_map;
}

ServiceWorkerCacheStorage::RequestResponseList* ServiceWorkerCacheStorage::request_response_list(ServiceWorkerPartition const& partition, CacheId cache_id)
{
    // A process can name only the caches of its own partitions.
    auto cache = m_caches.get(cache_id);
    if (!cache.has_value() || (*cache)->partition != partition)
        return nullptr;
    return &(*cache)->request_response_list;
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
        // FIXME: Limit the size of the caches.
        auto cache_id = ++m_next_cache_id;
        m_caches.set(cache_id, make<Cache>(partition, RequestResponseList {}, UnixDateTime::now(), true, Vector<ClientWithCacheObjects> {}));
        name_to_cache_map.set(request.cache_name, cache_id);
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
            if (cache.clients_with_cache_objects.is_empty())
                m_caches.remove(*cache_id);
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

enum class WithBodies : u8 {
    No,
    Yes,
};

static Vector<CachedRequestResponse> copies_of(Vector<CachedRequestResponse> const& request_response_list, ReadonlySpan<size_t> indices, WithBodies with_bodies)
{
    Vector<CachedRequestResponse> copies;
    copies.ensure_capacity(indices.size());
    for (auto index : indices) {
        auto const& item = request_response_list[index];
        copies.unchecked_append({
            .request = item.request,
            .response = {
                .filtered_header_list = item.response.filtered_header_list,
                .description = item.response.description,
                .body = with_bodies == WithBodies::Yes ? item.response.body : Optional<ByteBuffer> {},
            },
        });
    }
    return copies;
}

// Cache.match() checks the response of every item that matches and resolves with that of the first, so it gets all of
// the items but only the first one's body.
static Vector<CachedRequestResponse> copies_for_first_match(Vector<CachedRequestResponse> const& request_response_list, ReadonlySpan<size_t> indices)
{
    auto copies = copies_of(request_response_list, indices.trim(1), WithBodies::Yes);
    if (indices.size() > 1)
        copies.extend(copies_of(request_response_list, indices.slice(1), WithBodies::No));
    return copies;
}

// https://w3c.github.io/ServiceWorker/#cache-matchall
static Vector<size_t> match_all(Vector<CachedRequestResponse> const& request_response_list, Optional<CachedRequest> const& request, CacheQueryParameters options)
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
        auto const& request_response_list = m_caches.get(cache_id).value()->request_response_list;
        auto responses = match_all(request_response_list, request.request, request.options);
        return copies_for_first_match(request_response_list, responses);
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
    auto* request_response_list = this->request_response_list(partition, request.cache);
    if (!request_response_list || (request.request.has_value() && !is_well_formed(*request.request)))
        return CacheStorageError::TypeError;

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
    auto* cache = request_response_list(partition, request.cache);
    if (!cache)
        return CacheStorageError::TypeError;

    // 2. Let backupCache be a new request response list that is a copy of cache.
    // 3. Let addedItems be an empty list.
    // 4. Try running the following substeps atomically:
    // NB: Whether an operation throws depends on the operations before it alone, not on cache. So these steps check
    //     every operation before any of them changes cache, which then has nothing to undo.
    Vector<CacheBatchOperationDescriptor const*> added_items;
    for (auto const& operation : request.operations) {
        if (!is_well_formed(operation.request))
            return CacheStorageError::TypeError;

        // 2.1. If operation's type matches neither "delete" nor "put", throw a TypeError.
        // 2.2. If operation's type matches "delete" and operation's response is not null, throw a TypeError.
        if (operation.type == CacheBatchOperationType::Delete && operation.response.has_value())
            return CacheStorageError::TypeError;

        // 2.3. If the result of running Query Cache with operation's request, operation's options, and addedItems is
        //      not empty, throw an "InvalidStateError" DOMException.
        for (auto const* added_item : added_items) {
            if (request_matches_cached_item(operation.request, added_item->request, &*added_item->response, operation.options))
                return CacheStorageError::InvalidStateError;
        }

        if (operation.type == CacheBatchOperationType::Put) {
            // 2.6.1. If operation's response is null, throw a TypeError.
            if (!operation.response.has_value())
                return CacheStorageError::TypeError;

            // 2.6.3. If r's url's scheme is not one of "http" and "https", throw a TypeError.
            // 2.6.4. If r's method is not `GET`, throw a TypeError.
            if (!url_of(operation.request).scheme().is_one_of("http"sv, "https"sv) || operation.request.method != "GET"sv)
                return CacheStorageError::TypeError;

            // 2.6.10. Append operation's request/operation's response to addedItems.
            added_items.append(&operation);
        }
    }

    m_caches.get(request.cache).value()->last_write = UnixDateTime::now();

    // 1. Let resultList be an empty list.
    // AD-HOC: The result is whether a "delete" operation removed an item, which is what Cache.delete() resolves with.
    //         The steps append to resultList for every operation, so delete() would always resolve with true.
    //         https://github.com/w3c/ServiceWorker/issues/1677
    bool removed_any_items = false;
    auto remove_items = [&](Vector<size_t> const& indices) {
        for (size_t i = indices.size(); i > 0; --i)
            cache->remove(indices[i - 1]);
        removed_any_items |= !indices.is_empty();
    };

    // 2. For each operation in operations:
    for (auto const& operation : request.operations) {
        // 4. Let requestResponses be an empty list.
        // 5. If operation's type matches "delete", then:
        if (operation.type == CacheBatchOperationType::Delete) {
            // 1. Set requestResponses to the result of running Query Cache with operation's request and operation's
            //    options.
            // 2. For each requestResponse in requestResponses:
            //    1. Remove the item whose value matches requestResponse from cache.
            remove_items(query_cache(operation.request, operation.options, *cache));
        }
        // 6. Else if operation's type matches "put", then:
        else {
            // 5. If operation's options is not null, throw a TypeError.
            // NB: The options of a "put" operation are not read.
            // 6. Set requestResponses to the result of running Query Cache with operation's request.
            // 7. For each requestResponse of requestResponses:
            //    1. Remove the item whose value matches requestResponse from cache.
            remove_items(query_cache(operation.request, {}, *cache));

            // 8. Append operation's request/operation's response to cache.
            // FIXME: 9. If the cache write operation in the previous two steps failed due to exceeding the granted
            //           quota limit, throw a QuotaExceededError.
            cache->append(CachedRequestResponse {
                .request = operation.request,
                .response = *operation.response,
            });
        }

        // 7. Append operation's request/operation's response to resultList.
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
        if (!(*cache)->is_in_name_to_cache_map && clients.is_empty())
            m_caches.remove(cache_id);
    }
}

void ServiceWorkerCacheStorage::client_was_discarded(Web::HTML::EnvironmentId const& client)
{
    m_caches.remove_all_matching([&](auto const&, auto& cache) {
        cache->clients_with_cache_objects.remove_all_matching([&](auto const& candidate) { return candidate.client == client; });
        return !cache->is_in_name_to_cache_map && cache->clients_with_cache_objects.is_empty();
    });
}

void ServiceWorkerCacheStorage::remove_caches_of_partitions_matching(Function<bool(ServiceWorkerPartition const&)> const& matches)
{
    m_name_to_cache_maps.remove_all_matching([&](auto const& caches) { return matches(caches->partition); });
    m_caches.remove_all_matching([&](auto const&, auto const& cache) { return matches(cache->partition); });
}

void ServiceWorkerCacheStorage::remove_caches_written_since(UnixDateTime since)
{
    Vector<Web::ServiceWorker::CacheId> removed_caches;
    for (auto const& [cache_id, cache] : m_caches) {
        if (cache->last_write >= since)
            removed_caches.append(cache_id);
    }
    for (auto cache_id : removed_caches)
        m_caches.remove(cache_id);
    for (auto& caches : m_name_to_cache_maps)
        caches->name_to_cache_map.remove_all_matching([&](auto const&, auto const& cache_id) { return removed_caches.contains_slow(cache_id); });
}

}
