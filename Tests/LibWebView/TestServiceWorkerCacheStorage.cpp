/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/ServiceWorkerCacheStorage.h>

using WebView::ServiceWorkerCacheStorage;
using WebView::ServiceWorkerPartition;
using namespace Web::ServiceWorker;

static URL::URL url(StringView string)
{
    return URL::Parser::basic_parse(string).release_value();
}

static ServiceWorkerPartition partition(StringView origin, Optional<Utf16String> top_level_site = {})
{
    return {
        .storage_key = { .origin = url(origin).origin() },
        .top_level_site = move(top_level_site),
        .has_cross_site_ancestor = false,
    };
}

static Web::HTML::EnvironmentId const& client()
{
    static Web::HTML::EnvironmentId client = Web::HTML::EnvironmentId::generate();
    return client;
}

static CachedRequest request(StringView request_url, Vector<HTTP::Header> headers = {})
{
    return {
        .method = "GET"sv,
        .url_list = { url(request_url) },
        .header_list = move(headers),
        .description = {},
    };
}

static CachedResponse response(StringView body, Vector<HTTP::Header> headers = {})
{
    return {
        .filtered_header_list = move(headers),
        .description = {},
        .body = MUST(ByteBuffer::copy(body.bytes())),
    };
}

static CacheId open(ServiceWorkerCacheStorage& storage, ServiceWorkerPartition const& partition, Utf16String name)
{
    auto result = storage.perform(partition, client(), { CacheStorageNameRequest { .operation = CacheStorageNameOperation::Open, .cache_name = move(name) } });
    return result.get<CacheStorageOpenedCache>().cache;
}

static CacheStorageResult put(ServiceWorkerCacheStorage& storage, ServiceWorkerPartition const& partition, CacheId cache, CachedRequest request, CachedResponse response)
{
    CacheBatchRequest batch { .cache = cache, .operations = {} };
    batch.operations.append({ .type = CacheBatchOperationType::Put, .request = move(request), .response = move(response), .options = {} });
    return storage.perform(partition, client(), { move(batch) });
}

static Vector<CachedRequestResponse> match_all(ServiceWorkerCacheStorage& storage, ServiceWorkerPartition const& partition, CacheId cache, Optional<CachedRequest> request = {}, CacheQueryParameters options = {})
{
    auto result = storage.perform(partition, client(), { CacheQueryRequest { .cache = cache, .kind = CacheQueryKind::MatchAll, .request = move(request), .options = options } });
    return result.get<CacheStorageItems>().items;
}

TEST_CASE(a_partition_reaches_only_its_own_caches)
{
    ServiceWorkerCacheStorage storage;
    auto example = partition("https://example.com"sv);
    auto other_origin = partition("https://other.example"sv);
    auto other_top_level_site = partition("https://example.com"sv, "https://top.example"_utf16);

    auto cache = open(storage, example, "cache"_utf16);
    (void)put(storage, example, cache, request("https://example.com/a"sv), response("secret"sv));

    for (auto const& other : { other_origin, other_top_level_site }) {
        auto has = storage.perform(other, client(), { CacheStorageNameRequest { .operation = CacheStorageNameOperation::Has, .cache_name = "cache"_utf16 } });
        EXPECT(!has.get<bool>());
        auto query = storage.perform(other, client(), { CacheQueryRequest { .cache = cache, .kind = CacheQueryKind::MatchAll, .request = {}, .options = {} } });
        EXPECT(query.get<CacheStorageError>() == CacheStorageError::TypeError);
        EXPECT(put(storage, other, cache, request("https://example.com/b"sv), response("planted"sv)).get<CacheStorageError>() == CacheStorageError::TypeError);
        auto match = storage.perform(other, client(), { CacheStorageMatchRequest { .request = request("https://example.com/a"sv), .options = {}, .cache_name = {} } });
        EXPECT(match.get<CacheStorageItems>().items.is_empty());
    }
    EXPECT_EQ(match_all(storage, example, cache).size(), 1u);
}

TEST_CASE(a_cache_without_a_name_goes_with_the_clients_that_opened_it)
{
    ServiceWorkerCacheStorage storage;
    auto example = partition("https://example.com"sv);
    auto first_client = Web::HTML::EnvironmentId::generate();
    auto second_client = Web::HTML::EnvironmentId::generate();
    auto open_for = [&](Web::HTML::EnvironmentId const& opener) {
        return storage.perform(example, opener, { CacheStorageNameRequest { .operation = CacheStorageNameOperation::Open, .cache_name = "cache"_utf16 } }).get<CacheStorageOpenedCache>().cache;
    };
    auto can_be_queried = [&](CacheId cache) {
        return storage.perform(example, first_client, { CacheQueryRequest { .cache = cache, .kind = CacheQueryKind::MatchAll, .request = {}, .options = {} } }).has<CacheStorageItems>();
    };

    auto cache = open_for(first_client);
    EXPECT_EQ(open_for(second_client), cache);

    storage.client_was_discarded(first_client);
    storage.client_was_discarded(second_client);
    EXPECT(can_be_queried(cache));

    EXPECT_EQ(open_for(first_client), cache);
    EXPECT_EQ(open_for(second_client), cache);
    (void)storage.perform(example, first_client, { CacheStorageNameRequest { .operation = CacheStorageNameOperation::Delete, .cache_name = "cache"_utf16 } });
    EXPECT(can_be_queried(cache));
    storage.client_was_discarded(first_client);
    EXPECT(can_be_queried(cache));
    storage.client_was_discarded(second_client);
    EXPECT(!can_be_queried(cache));
}

TEST_CASE(a_cache_without_a_name_goes_with_its_last_cache_object)
{
    ServiceWorkerCacheStorage storage;
    auto example = partition("https://example.com"sv);
    auto first_client = Web::HTML::EnvironmentId::generate();
    auto second_client = Web::HTML::EnvironmentId::generate();
    auto open_for = [&](Web::HTML::EnvironmentId const& opener, Utf16String name) {
        return storage.perform(example, opener, { CacheStorageNameRequest { .operation = CacheStorageNameOperation::Open, .cache_name = move(name) } }).get<CacheStorageOpenedCache>().cache;
    };
    auto can_be_queried = [&](CacheId cache) {
        return storage.perform(example, first_client, { CacheQueryRequest { .cache = cache, .kind = CacheQueryKind::MatchAll, .request = {}, .options = {} } }).has<CacheStorageItems>();
    };

    auto cache = open_for(first_client, "cache"_utf16);
    EXPECT_EQ(open_for(first_client, "cache"_utf16), cache);
    EXPECT_EQ(open_for(second_client, "cache"_utf16), cache);
    (void)put(storage, example, cache, request("https://example.com/a"sv), response("a body"sv));
    Array released { cache };

    // A cache that has its name stays when its objects go.
    storage.client_released_cache_objects(first_client, released);
    storage.client_released_cache_objects(first_client, released);
    storage.client_released_cache_objects(second_client, released);
    EXPECT(can_be_queried(cache));

    EXPECT_EQ(open_for(first_client, "cache"_utf16), cache);
    EXPECT_EQ(open_for(first_client, "cache"_utf16), cache);
    EXPECT_EQ(open_for(second_client, "cache"_utf16), cache);
    (void)storage.perform(example, first_client, { CacheStorageNameRequest { .operation = CacheStorageNameOperation::Delete, .cache_name = "cache"_utf16 } });

    storage.client_released_cache_objects(first_client, released);
    storage.client_released_cache_objects(second_client, released);
    storage.client_released_cache_objects(second_client, released);
    EXPECT(can_be_queried(cache));

    storage.client_released_cache_objects(first_client, released);
    EXPECT(!can_be_queried(cache));
}

TEST_CASE(a_cache_goes_with_its_partition)
{
    ServiceWorkerCacheStorage storage;
    auto example = partition("https://example.com"sv);
    auto cache = open(storage, example, "cache"_utf16);
    (void)put(storage, example, cache, request("https://example.com/a"sv), response("one"sv));

    storage.remove_caches_of_partitions_matching([&](auto const& candidate) { return candidate == example; });
    auto query = storage.perform(example, client(), { CacheQueryRequest { .cache = cache, .kind = CacheQueryKind::MatchAll, .request = {}, .options = {} } });
    EXPECT(query.get<CacheStorageError>() == CacheStorageError::TypeError);
    auto keys = storage.perform(example, client(), { CacheStorageNameRequest { .operation = CacheStorageNameOperation::Keys, .cache_name = {} } });
    EXPECT(keys.get<CacheStorageNames>().names.is_empty());
}
