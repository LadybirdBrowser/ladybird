/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/File.h>
#include <LibDatabase/Database.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/ServiceWorkerCacheStorage.h>
#include <LibWebView/ServiceWorkerCacheStore.h>
#include <LibWebView/ServiceWorkerStore.h>

using WebView::ServiceWorkerCacheStorage;
using WebView::ServiceWorkerCacheStore;
using WebView::ServiceWorkerPartition;
using WebView::ServiceWorkerStore;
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

static CachedRequest request(StringView request_url, Vector<HTTP::Header> headers = {}, StringView method = "GET"sv)
{
    FetchEventRequest description {
        .method = method,
        .url_list = { url(request_url) },
        .redirect_chain = {},
        .origin = {},
        .header_list = headers,
        .body = {},
        .destination = {},
        .mode = Web::Fetch::Infrastructure::Request::Mode::NoCORS,
        .credentials_mode = Web::Fetch::Infrastructure::Request::CredentialsMode::SameOrigin,
        .cache_mode = HTTP::CacheMode::Default,
        .redirect_mode = Web::Fetch::Infrastructure::Request::RedirectMode::Follow,
        .referrer = Web::Fetch::Infrastructure::RequestReferrer::NoReferrer,
        .referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::EmptyString,
        .integrity_metadata = {},
        .keepalive = false,
        .reload_navigation = false,
        .history_navigation = false,
        .client_id = {},
        .resulting_client_id = {},
        .replaces_client_id = {},
        .navigation_is_preloaded = false,
    };
    return {
        .method = method,
        .url_list = { url(request_url) },
        .header_list = move(headers),
        .description = description_bytes(description),
    };
}

static CachedResponse response(StringView body, Vector<HTTP::Header> headers = {}, Web::Fetch::Infrastructure::Response::Type type = Web::Fetch::Infrastructure::Response::Type::Default)
{
    FetchEventResponse description;
    description.type = type;
    description.header_list = headers;
    return {
        .description = description_bytes(description),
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

static void expect_usage_to_be_what_the_caches_and_names_are_charged(ServiceWorkerCacheStorage const& storage, ServiceWorkerPartition const& partition)
{
    EXPECT_EQ(storage.usage(partition), storage.computed_usage_for_testing(partition));
}

static void set_quota_of_partition(ServiceWorkerCacheStorage& storage, u64 quota)
{
    ServiceWorkerCacheStorage::Quotas quotas;
    quotas.of_partition = quota;
    storage.set_quotas_for_testing(quotas);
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
    EXPECT(storage.usage(example) > 0);

    storage.client_released_cache_objects(first_client, released);
    storage.client_released_cache_objects(second_client, released);
    storage.client_released_cache_objects(second_client, released);
    EXPECT(can_be_queried(cache));
    EXPECT(storage.usage(example) > 0);

    storage.client_released_cache_objects(first_client, released);
    EXPECT(!can_be_queried(cache));
    EXPECT_EQ(storage.usage(example), 0u);
    expect_usage_to_be_what_the_caches_and_names_are_charged(storage, example);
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

static CacheStorageResult delete_(ServiceWorkerCacheStorage& storage, ServiceWorkerPartition const& partition, CacheId cache, CachedRequest request)
{
    CacheBatchRequest batch { .cache = cache, .operations = {} };
    batch.operations.append({ .type = CacheBatchOperationType::Delete, .request = move(request), .response = {}, .options = {} });
    return storage.perform(partition, client(), { move(batch) });
}

TEST_CASE(a_change_that_would_exceed_the_quota_of_its_partition_is_refused)
{
    ServiceWorkerCacheStorage storage;
    auto example = partition("https://example.com"sv);
    auto other = partition("https://other.example"sv);
    auto cache = open(storage, example, "cache"_utf16);
    auto other_cache = open(storage, other, "cache"_utf16);
    auto usage_of_name = storage.usage(example);

    auto body = ByteString::repeated('a', 4000);
    EXPECT(!put(storage, example, cache, request("https://example.com/a"sv), response(body)).has<CacheStorageError>());
    auto usage_of_one = storage.usage(example) - usage_of_name;
    EXPECT(usage_of_one >= body.length());
    EXPECT_EQ(storage.usage(other), usage_of_name);

    set_quota_of_partition(storage, usage_of_name + usage_of_one * 2 + usage_of_one / 2);
    EXPECT(!put(storage, example, cache, request("https://example.com/b"sv), response(body)).has<CacheStorageError>());
    auto refused = put(storage, example, cache, request("https://example.com/c"sv), response(body));
    EXPECT(refused.get<CacheStorageError>() == CacheStorageError::QuotaExceededError);
    EXPECT_EQ(match_all(storage, example, cache).size(), 2u);
    EXPECT_EQ(storage.usage(example), usage_of_name + usage_of_one * 2);

    EXPECT(put(storage, example, cache, request("https://example.com/a"sv), response(body)).get<bool>());
    EXPECT_EQ(storage.usage(example), usage_of_name + usage_of_one * 2);
    EXPECT(!put(storage, other, other_cache, request("https://other.example/a"sv), response(body)).has<CacheStorageError>());
    EXPECT(storage.usage(other) >= body.length());

    EXPECT(delete_(storage, example, cache, request("https://example.com/b"sv)).get<bool>());
    EXPECT_EQ(storage.usage(example), usage_of_name + usage_of_one);
    EXPECT(!put(storage, example, cache, request("https://example.com/c"sv), response(body)).has<CacheStorageError>());
    expect_usage_to_be_what_the_caches_and_names_are_charged(storage, example);
    expect_usage_to_be_what_the_caches_and_names_are_charged(storage, other);

    storage.remove_caches_written_since(UnixDateTime::epoch());
    EXPECT_EQ(storage.usage(example), 0u);
    EXPECT_EQ(storage.usage(other), 0u);
    expect_usage_to_be_what_the_caches_and_names_are_charged(storage, example);
}

static NonnullRefPtr<Database::Database> create_database()
{
    auto database = MUST(Database::Database::create_memory_backed());
    EXPECT_EQ(MUST(ServiceWorkerStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    return database;
}

static bool is_refused(CacheStorageResult const& result)
{
    auto const* error = result.get_pointer<CacheStorageError>();
    return error && *error == CacheStorageError::QuotaExceededError;
}

TEST_CASE(the_partitions_of_a_pool_share_its_quota)
{
    ServiceWorkerCacheStorage storage;
    auto first = partition("https://a.example"sv, "https://top.example"_utf16);
    auto of_the_same_site = partition("https://sub.a.example"sv, "https://top.example"_utf16);
    auto of_another_site = partition("https://b.example"sv, "https://top.example"_utf16);
    auto under_another_top_level_site = partition("https://a.example"sv, "https://elsewhere.example"_utf16);
    auto with_a_cross_site_ancestor = first;
    with_a_cross_site_ancestor.has_cross_site_ancestor = true;
    auto first_cache = open(storage, first, "cache"_utf16);
    auto cache_of_the_same_site = open(storage, of_the_same_site, "cache"_utf16);
    auto usage_of_name = storage.usage(first);

    auto body = ByteString::repeated('a', 4000);
    EXPECT(!is_refused(put(storage, first, first_cache, request("https://a.example/1"sv), response(body))));
    auto usage_of_one = storage.usage(first) - usage_of_name;

    // The pool has room for the names of both caches and one put, but not for another.
    ServiceWorkerCacheStorage::Quotas quotas;
    quotas.of_pool = usage_of_name * 2 + usage_of_one + usage_of_one / 2;
    storage.set_quotas_for_testing(quotas);
    EXPECT(is_refused(put(storage, of_the_same_site, cache_of_the_same_site, request("https://sub.a.example/1"sv), response(body))));
    EXPECT(match_all(storage, of_the_same_site, cache_of_the_same_site).is_empty());
    for (auto const& other : { of_another_site, under_another_top_level_site, with_a_cross_site_ancestor }) {
        auto other_cache = open(storage, other, "cache"_utf16);
        EXPECT(!is_refused(put(storage, other, other_cache, request("https://a.example/1"sv), response(body))));
    }

    EXPECT(delete_(storage, first, first_cache, request("https://a.example/1"sv)).get<bool>());
    EXPECT(!is_refused(put(storage, of_the_same_site, cache_of_the_same_site, request("https://sub.a.example/1"sv), response(body))));
}

TEST_CASE(the_scripts_of_a_partition_count_against_the_quotas_of_its_caches)
{
    ServiceWorkerCacheStorage storage;
    auto example = partition("https://example.com"sv, "https://top.example"_utf16);
    auto other = partition("https://other.example.com"sv, "https://top.example"_utf16);
    ServiceWorkerCacheStorage::Quotas quotas;
    quotas.of_partition = 1000;
    quotas.of_pool = 1500;
    storage.set_quotas_for_testing(quotas);

    EXPECT(storage.fits_the_quotas(example, 0, 600));
    storage.charge_scripts(example, 600);
    EXPECT_EQ(storage.usage(example), 600u);
    EXPECT(!storage.fits_the_quotas(example, 0, 401));
    EXPECT(storage.fits_the_quotas(example, 0, 400));
    EXPECT(storage.fits_the_quotas(example, 600, 1000));
    EXPECT(!storage.fits_the_quotas(other, 0, 901));
    EXPECT(storage.fits_the_quotas(other, 0, 900));

    // A size charged twice counts once against the quotas of the partition and of its pool.
    EXPECT(storage.fits_the_quotas(example, 0, 500, 100));
    EXPECT(!storage.fits_the_quotas(example, 0, 501, 100));
    storage.charge_scripts(other, 600);
    EXPECT(storage.fits_the_quotas(example, 0, 400, 100));
    EXPECT(!storage.fits_the_quotas(example, 0, 401, 100));
    storage.release_scripts(other, 600);

    auto cache = open(storage, example, "cache"_utf16);
    auto body = ByteString::repeated('a', 400);
    EXPECT(is_refused(put(storage, example, cache, request("https://example.com/a"sv), response(body))));

    storage.release_scripts(example, 600);
    EXPECT_EQ(storage.usage(example), "cache"sv.length() * sizeof(char16_t));
    EXPECT(!is_refused(put(storage, example, cache, request("https://example.com/a"sv), response(body))));

    // The scripts' charge stays when the partition's caches go.
    storage.charge_scripts(example, 100);
    storage.remove_caches_of_partitions_matching([&](auto const& candidate) { return candidate == example; });
    EXPECT_EQ(storage.usage(example), 100u);
    expect_usage_to_be_what_the_caches_and_names_are_charged(storage, example);
}

// Each of three top-level sites puts twice. The quota of a session that keeps its caches in memory has room for five of
// the puts, which no one site reaches.
static Vector<bool> refusals_of_puts_by_three_sites(ServiceWorkerCacheStorage& storage)
{
    auto body = ByteString::repeated('a', 4000);
    auto probe = partition("https://probe.example"sv, "https://probe.example"_utf16);
    auto probe_cache = open(storage, probe, "cache"_utf16);
    auto usage_of_name = storage.usage(probe);
    (void)put(storage, probe, probe_cache, request("https://probe.example/1"sv), response(body));
    auto usage_of_one = storage.usage(probe) - usage_of_name;
    storage.remove_caches_of_partitions_matching([&](auto const& candidate) { return candidate == probe; });

    ServiceWorkerCacheStorage::Quotas quotas;
    quotas.of_session_in_memory = usage_of_name * 3 + usage_of_one * 5 + usage_of_one / 2;
    storage.set_quotas_for_testing(quotas);

    Vector<bool> refusals;
    for (auto site : { "https://a.example"sv, "https://b.example"sv, "https://c.example"sv }) {
        auto site_partition = partition(site, Utf16String::from_utf8(site));
        auto cache = open(storage, site_partition, "cache"_utf16);
        for (auto path : { "/1"sv, "/2"sv })
            refusals.append(is_refused(put(storage, site_partition, cache, request(ByteString::formatted("{}{}", site, path)), response(body))));
    }
    return refusals;
}

TEST_CASE(a_session_without_a_store_refuses_a_write_once_its_sites_together_exceed_its_quota)
{
    ServiceWorkerCacheStorage storage;
    EXPECT(refusals_of_puts_by_three_sites(storage) == (Vector { false, false, false, false, false, true }));

    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    ServiceWorkerCacheStorage storage_with_a_store;
    storage_with_a_store.load_stored_caches(*store);
    EXPECT(refusals_of_puts_by_three_sites(storage_with_a_store) == (Vector { false, false, false, false, false, false }));
}

static Vector<Utf16String> names(ServiceWorkerCacheStorage& storage, ServiceWorkerPartition const& partition)
{
    auto keys = storage.perform(partition, client(), { CacheStorageNameRequest { .operation = CacheStorageNameOperation::Keys, .cache_name = {} } });
    return keys.get<CacheStorageNames>().names;
}

TEST_CASE(the_name_of_a_cache_is_charged)
{
    ServiceWorkerCacheStorage storage;
    auto example = partition("https://example.com"sv);
    auto open_cache = [&](Utf16String name) {
        return storage.perform(example, client(), { CacheStorageNameRequest { .operation = CacheStorageNameOperation::Open, .cache_name = move(name) } });
    };
    EXPECT_EQ(storage.usage(example), 0u);

    EXPECT(open_cache("name"_utf16).has<CacheStorageOpenedCache>());
    EXPECT_EQ(storage.usage(example), 8u);

    set_quota_of_partition(storage, 16);
    EXPECT(open_cache("a long name"_utf16).get<CacheStorageError>() == CacheStorageError::QuotaExceededError);
    EXPECT(names(storage, example) == (Vector { "name"_utf16 }));
    EXPECT(open_cache("name"_utf16).has<CacheStorageOpenedCache>());
    EXPECT(open_cache("more"_utf16).has<CacheStorageOpenedCache>());
    EXPECT_EQ(storage.usage(example), 16u);

    (void)storage.perform(example, client(), { CacheStorageNameRequest { .operation = CacheStorageNameOperation::Delete, .cache_name = "name"_utf16 } });
    EXPECT_EQ(storage.usage(example), 8u);
    expect_usage_to_be_what_the_caches_and_names_are_charged(storage, example);

    storage.client_was_discarded(client());
    expect_usage_to_be_what_the_caches_and_names_are_charged(storage, example);
    storage.remove_caches_of_partitions_matching([&](auto const& candidate) { return candidate == example; });
    EXPECT_EQ(storage.usage(example), 0u);
}

TEST_CASE(a_batch_matches_requests_that_differ_in_their_query_or_fragment_as_the_steps_say)
{
    ServiceWorkerCacheStorage storage;
    auto example = partition("https://example.com"sv);
    auto cache = open(storage, example, "cache"_utf16);
    auto batch = [&](Vector<CacheBatchOperationDescriptor> operations) {
        return storage.perform(example, client(), { CacheBatchRequest { .cache = cache, .operations = move(operations) } });
    };
    auto put_operation = [](StringView url) {
        return CacheBatchOperationDescriptor { .type = CacheBatchOperationType::Put, .request = request(url), .response = response(url), .options = {} };
    };
    CacheQueryParameters ignoring_search { .ignore_search = true, .ignore_method = false, .ignore_vary = false };

    EXPECT(batch({ put_operation("https://example.com/a#one"sv), put_operation("https://example.com/a#two"sv) }).get<CacheStorageError>() == CacheStorageError::InvalidStateError);
    EXPECT(!batch({ put_operation("https://example.com/a?1"sv), put_operation("https://example.com/a?2"sv), put_operation("https://example.com/b"sv) }).has<CacheStorageError>());
    EXPECT_EQ(match_all(storage, example, cache).size(), 3u);

    auto deletion_ignoring_search = CacheBatchOperationDescriptor { .type = CacheBatchOperationType::Delete, .request = request("https://example.com/a#fragment"sv), .response = {}, .options = ignoring_search };
    EXPECT(batch({ put_operation("https://example.com/a?2"sv), deletion_ignoring_search }).get<CacheStorageError>() == CacheStorageError::InvalidStateError);
    EXPECT(batch({ deletion_ignoring_search, put_operation("https://example.com/c"sv) }).get<bool>());

    auto all = match_all(storage, example, cache);
    EXPECT_EQ(all.size(), 2u);
    EXPECT_EQ(all[0].request.url_list.first(), url("https://example.com/b"sv));
    EXPECT_EQ(all[1].request.url_list.first(), url("https://example.com/c"sv));
}

TEST_CASE(a_put_with_a_description_that_cannot_be_read_throws)
{
    ServiceWorkerCacheStorage storage;
    auto example = partition("https://example.com"sv);
    auto cache = open(storage, example, "cache"_utf16);

    auto undescribed_request = request("https://example.com/a"sv);
    undescribed_request.description = {};
    EXPECT(put(storage, example, cache, move(undescribed_request), response("a"sv)).get<CacheStorageError>() == CacheStorageError::TypeError);

    auto undescribed_response = response("a"sv);
    undescribed_response.description = MUST(ByteBuffer::copy("not a description"sv.bytes()));
    EXPECT(put(storage, example, cache, request("https://example.com/a"sv), move(undescribed_response)).get<CacheStorageError>() == CacheStorageError::TypeError);
    EXPECT(match_all(storage, example, cache).is_empty());

    auto mislabeled = request("https://example.com/described"sv);
    mislabeled.url_list = { url("https://example.com/claimed"sv) };
    EXPECT(!put(storage, example, cache, move(mislabeled), response("a"sv)).get<bool>());
    EXPECT_EQ(match_all(storage, example, cache, request("https://example.com/described"sv)).size(), 1u);
    EXPECT(match_all(storage, example, cache, request("https://example.com/claimed"sv)).is_empty());
}

TEST_CASE(caches_are_taken_up_from_the_store)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    auto example = partition("https://example.com"sv);
    auto partitioned = partition("https://example.com"sv, "https://top.example"_utf16);
    Vector<HTTP::Header> english { HTTP::Header { "Accept-Language"sv, "en"sv } };
    Vector<HTTP::Header> german { HTTP::Header { "Accept-Language"sv, "de"sv } };

    CacheId first = 0;
    CacheId second = 0;
    {
        ServiceWorkerCacheStorage storage;
        storage.load_stored_caches(*store);
        first = open(storage, example, "first"_utf16);
        second = open(storage, example, "second"_utf16);
        (void)open(storage, partitioned, "of another partition"_utf16);
        (void)put(storage, example, first, request("https://example.com/replaced"sv), response("replaced"sv));
        (void)put(storage, example, first, request("https://example.com/page"sv, english), response("hello"sv, { HTTP::Header { "Vary"sv, "Accept-Language"sv } }));
        (void)put(storage, example, first, request("https://example.com/replaced"sv), response("the replacement"sv));
        auto without_body = response(""sv);
        without_body.body = {};
        (void)put(storage, example, second, request("https://example.com/empty"sv), move(without_body));

        CacheBatchRequest batch { .cache = first, .operations = {} };
        batch.operations.append({ .type = CacheBatchOperationType::Delete, .request = request("https://example.com/page"sv, english), .response = {}, .options = {} });
        batch.operations.append({ .type = CacheBatchOperationType::Put, .request = request("https://example.com/twice"sv), .response = response("one"sv), .options = {} });
        batch.operations.append({ .type = CacheBatchOperationType::Put, .request = request("https://example.com/twice"sv), .response = response("two"sv), .options = {} });
        EXPECT(storage.perform(example, client(), { move(batch) }).has<CacheStorageError>());
    }

    ServiceWorkerCacheStorage storage;
    storage.load_stored_caches(*store);
    EXPECT(names(storage, example) == (Vector { "first"_utf16, "second"_utf16 }));
    EXPECT(names(storage, partitioned) == (Vector { "of another partition"_utf16 }));
    EXPECT_EQ(open(storage, example, "first"_utf16), first);
    EXPECT_EQ(open(storage, example, "second"_utf16), second);

    auto all = match_all(storage, example, first);
    EXPECT_EQ(all.size(), 2u);
    EXPECT_EQ(all[0].request.url_list.first(), url("https://example.com/page"sv));
    EXPECT_EQ(StringView { all[0].response.body->bytes() }, "hello"sv);
    EXPECT_EQ(all[1].request.url_list.first(), url("https://example.com/replaced"sv));
    EXPECT_EQ(StringView { all[1].response.body->bytes() }, "the replacement"sv);

    EXPECT_EQ(match_all(storage, example, first, request("https://example.com/page"sv, english)).size(), 1u);
    EXPECT(match_all(storage, example, first, request("https://example.com/page"sv, german)).is_empty());

    auto empty = match_all(storage, example, second);
    EXPECT_EQ(empty.size(), 1u);
    EXPECT(!empty[0].response.body.has_value());

    auto keys = storage.perform(example, client(), { CacheQueryRequest { .cache = first, .kind = CacheQueryKind::Keys, .request = {}, .options = {} } });
    EXPECT_EQ(keys.get<CacheStorageItems>().items.size(), 2u);
    EXPECT(!keys.get<CacheStorageItems>().items[0].response.body.has_value());

    auto third = open(storage, example, "third"_utf16);
    EXPECT(third > second);
    (void)put(storage, example, third, request("https://example.com/new"sv), response("new"sv));
    EXPECT_EQ(match_all(storage, example, first).size(), 2u);
    EXPECT_EQ(StringView { match_all(storage, example, third)[0].response.body->bytes() }, "new"sv);
}

TEST_CASE(what_a_stored_cache_is_charged_is_taken_up_with_it)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    auto example = partition("https://example.com"sv);

    u64 usage = 0;
    CacheId cache = 0;
    {
        ServiceWorkerCacheStorage storage;
        storage.load_stored_caches(*store);
        cache = open(storage, example, "cache"_utf16);
        (void)put(storage, example, cache, request("https://example.com/a"sv), response("a body"sv));
        (void)put(storage, example, cache, request("https://example.com/b"sv), response("another"sv, {}, Web::Fetch::Infrastructure::Response::Type::Opaque));
        usage = storage.usage(example);
        EXPECT(usage > 32 * KiB);
    }

    ServiceWorkerCacheStorage storage;
    storage.load_stored_caches(*store);
    EXPECT_EQ(storage.usage(example), usage);
    expect_usage_to_be_what_the_caches_and_names_are_charged(storage, example);

    // A response that is read from the cache has the padding that was stored with it.
    set_quota_of_partition(storage, usage);
    auto cached = match_all(storage, example, cache, request("https://example.com/b"sv));
    EXPECT_EQ(cached.size(), 1u);
    auto stored_again = put(storage, example, cache, request("https://example.com/b"sv), { .description = cached[0].response.description, .body = MUST(ByteBuffer::copy("another"sv.bytes())) });
    EXPECT(!stored_again.has<CacheStorageError>());
    EXPECT_EQ(storage.usage(example), usage);

    auto refused = put(storage, example, cache, request("https://example.com/c"sv), response("c"sv));
    EXPECT(refused.get<CacheStorageError>() == CacheStorageError::QuotaExceededError);
    EXPECT(delete_(storage, example, cache, request("https://example.com/b"sv)).get<bool>());
    EXPECT(storage.usage(example) < 32 * KiB);
    EXPECT(!put(storage, example, cache, request("https://example.com/c"sv), response("c"sv)).has<CacheStorageError>());
}

TEST_CASE(a_stored_item_that_cannot_be_read_is_deleted_when_its_cache_loads)
{
    Test::TemporaryDirectory temporary_directory { "TestServiceWorkerCacheStorage"sv };
    auto const& directory = temporary_directory.path().string();
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database, directory));
    auto example = partition("https://example.com"sv);

    CacheId cache = 0;
    {
        ServiceWorkerCacheStorage storage;
        storage.load_stored_caches(*store);
        cache = open(storage, example, "cache"_utf16);
        (void)put(storage, example, cache, request("https://example.com/readable"sv), response("readable"sv));
        (void)put(storage, example, cache, request("https://example.com/unreadable"sv), response("unreadable"sv));
    }
    auto statement = TRY_OR_FAIL(database->prepare_statement("UPDATE ServiceWorkerCacheItems SET request_mode = 99 WHERE id = 2;"sv));
    database->execute_statement(statement, {});

    ServiceWorkerCacheStorage storage;
    storage.load_stored_caches(*store);
    EXPECT_EQ(match_all(storage, example, cache).size(), 1u);
    expect_usage_to_be_what_the_caches_and_names_are_charged(storage, example);
    EXPECT_EQ(TRY_OR_FAIL(store->load_items(cache)).size(), 1u);
    EXPECT_EQ(storage.usage(example), "cache"sv.length() * sizeof(char16_t) + TRY_OR_FAIL(store->charged_size_of_cache(cache)));
    EXPECT(!FileSystem::exists(ByteString::formatted("{}/Caches/2", directory)));

    EXPECT(delete_(storage, example, cache, request("https://example.com/readable"sv)).get<bool>());
    EXPECT_EQ(storage.usage(example), "cache"sv.length() * sizeof(char16_t));
    expect_usage_to_be_what_the_caches_and_names_are_charged(storage, example);
}

TEST_CASE(a_stored_cache_that_lost_its_name_is_not_taken_up_again)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    auto example = partition("https://example.com"sv);

    CacheId cache = 0;
    {
        ServiceWorkerCacheStorage storage;
        storage.load_stored_caches(*store);
        cache = open(storage, example, "cache"_utf16);
        (void)put(storage, example, cache, request("https://example.com/a"sv), response("one"sv));

        (void)storage.perform(example, client(), { CacheStorageNameRequest { .operation = CacheStorageNameOperation::Delete, .cache_name = "cache"_utf16 } });
        (void)put(storage, example, cache, request("https://example.com/b"sv), response("two"sv));
        auto all = match_all(storage, example, cache);
        EXPECT_EQ(all.size(), 2u);
        EXPECT_EQ(StringView { all[1].response.body->bytes() }, "two"sv);
        EXPECT_EQ(TRY_OR_FAIL(store->load_items(cache)).size(), 2u);
    }

    ServiceWorkerCacheStorage storage;
    storage.load_stored_caches(*store);
    EXPECT(names(storage, example).is_empty());
    EXPECT(TRY_OR_FAIL(store->load_items(cache)).is_empty());

    auto new_cache = open(storage, example, "cache"_utf16);
    EXPECT(match_all(storage, example, new_cache).is_empty());
    EXPECT(!put(storage, example, new_cache, request("https://example.com/c"sv), response("three"sv)).has<CacheStorageError>());
    auto all = match_all(storage, example, new_cache);
    EXPECT_EQ(all.size(), 1u);
    EXPECT_EQ(StringView { all[0].response.body->bytes() }, "three"sv);
}

TEST_CASE(a_stored_cache_without_a_name_goes_with_the_clients_that_opened_it)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    auto example = partition("https://example.com"sv);
    ServiceWorkerCacheStorage storage;
    storage.load_stored_caches(*store);

    auto cache = open(storage, example, "cache"_utf16);
    (void)put(storage, example, cache, request("https://example.com/a"sv), response("one"sv));
    (void)storage.perform(example, client(), { CacheStorageNameRequest { .operation = CacheStorageNameOperation::Delete, .cache_name = "cache"_utf16 } });
    EXPECT_EQ(TRY_OR_FAIL(store->load_items(cache)).size(), 1u);

    storage.client_was_discarded(client());
    EXPECT(TRY_OR_FAIL(store->load_items(cache)).is_empty());
}

TEST_CASE(removed_caches_leave_the_store)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    auto example = partition("https://example.com"sv);
    auto other = partition("https://other.example"sv);

    CacheId removed = 0;
    {
        ServiceWorkerCacheStorage storage;
        storage.load_stored_caches(*store);
        removed = open(storage, example, "removed"_utf16);
        (void)put(storage, example, removed, request("https://example.com/a"sv), response("one"sv));
        auto kept = open(storage, other, "kept"_utf16);
        (void)put(storage, other, kept, request("https://other.example/a"sv), response("kept"sv));

        storage.remove_caches_of_partitions_matching([&](auto const& candidate) { return candidate == example; });
    }
    EXPECT(TRY_OR_FAIL(store->load_items(removed)).is_empty());

    {
        ServiceWorkerCacheStorage storage;
        storage.load_stored_caches(*store);
        EXPECT(names(storage, example).is_empty());
        EXPECT(names(storage, other) == (Vector { "kept"_utf16 }));

        storage.remove_caches_written_since(UnixDateTime::from_milliseconds_since_epoch(0));
    }

    ServiceWorkerCacheStorage storage;
    storage.load_stored_caches(*store);
    EXPECT(names(storage, other).is_empty());
    EXPECT(TRY_OR_FAIL(store->load_caches()).caches.is_empty());
}

TEST_CASE(the_first_match_is_the_first_whose_body_can_be_read)
{
    Test::TemporaryDirectory temporary_directory { "TestServiceWorkerCacheStorage"sv };
    auto const& directory = temporary_directory.path().string();
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database, directory));
    auto example = partition("https://example.com"sv);

    ServiceWorkerCacheStorage storage;
    storage.load_stored_caches(*store);
    auto cache = open(storage, example, "cache"_utf16);
    for (auto url : { "https://example.com/page?a"sv, "https://example.com/page?b"sv, "https://example.com/page?c"sv })
        (void)put(storage, example, cache, request(url), response(url));

    // The body of the first item is cut short, so it cannot be read.
    (void)TRY_OR_FAIL(Core::File::open(ByteString::formatted("{}/Caches/1", directory), Core::File::OpenMode::Write | Core::File::OpenMode::Truncate));

    CacheQueryParameters ignoring_search { .ignore_search = true, .ignore_method = false, .ignore_vary = false };
    auto from_cache = storage.perform(example, client(), { CacheQueryRequest { .cache = cache, .kind = CacheQueryKind::FirstMatch, .request = request("https://example.com/page"sv), .options = ignoring_search } });
    auto from_caches = storage.perform(example, client(), { CacheStorageMatchRequest { .request = request("https://example.com/page"sv), .options = ignoring_search, .cache_name = {} } });
    for (auto const* result : { &from_cache, &from_caches }) {
        auto const& items = result->get<CacheStorageItems>().items;
        EXPECT_EQ(items.size(), 2u);
        EXPECT_EQ(StringView { items[0].response.body->bytes() }, "https://example.com/page?b"sv);
        EXPECT(!items[1].response.body.has_value());
    }
}

TEST_CASE(a_deletion_that_removes_nothing_is_not_a_write)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    auto example = partition("https://example.com"sv);

    UnixDateTime after_the_writes;
    {
        ServiceWorkerCacheStorage storage;
        storage.load_stored_caches(*store);
        for (auto name : { "unchanged"_utf16, "changed"_utf16 }) {
            auto cache = open(storage, example, name);
            (void)put(storage, example, cache, request("https://example.com/a"sv), response("body"sv));
        }

        // The store keeps the time of a write in milliseconds.
        auto last_write = UnixDateTime::now().milliseconds_since_epoch();
        while (UnixDateTime::now().milliseconds_since_epoch() <= last_write) { }
        after_the_writes = UnixDateTime::from_milliseconds_since_epoch(UnixDateTime::now().milliseconds_since_epoch());

        EXPECT(!delete_(storage, example, open(storage, example, "unchanged"_utf16), request("https://example.com/b"sv)).get<bool>());
        EXPECT(delete_(storage, example, open(storage, example, "changed"_utf16), request("https://example.com/a"sv)).get<bool>());
    }

    ServiceWorkerCacheStorage storage;
    storage.load_stored_caches(*store);
    storage.remove_caches_written_since(after_the_writes);
    EXPECT(names(storage, example) == (Vector { "unchanged"_utf16 }));
    EXPECT(TRY_OR_FAIL(store->load_caches()).caches.size() == 1);
}
