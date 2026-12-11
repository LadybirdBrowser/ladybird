/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/DirIterator.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibDatabase/Database.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/ServiceWorkerCacheStore.h>
#include <LibWebView/ServiceWorkerStore.h>

using WebView::ServiceWorkerCacheStore;
using WebView::ServiceWorkerStore;
using namespace Web::ServiceWorker;

static NonnullRefPtr<Database::Database> create_database()
{
    auto database = MUST(Database::Database::create_memory_backed());
    EXPECT_EQ(MUST(ServiceWorkerStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    return database;
}

static URL::URL url(StringView string)
{
    return URL::Parser::basic_parse(string).release_value();
}

static Vector<ByteString> names_of_script_files(ByteString const& directory)
{
    Vector<ByteString> names;
    Core::DirIterator iterator { ByteString::formatted("{}/Scripts", directory), Core::DirIterator::SkipParentAndBaseDir };
    while (iterator.has_next())
        names.append(iterator.next_path());
    quick_sort(names);
    return names;
}

static ServiceWorkerStore::Worker worker(ServiceWorkerId id, ServiceWorkerState state)
{
    return {
        .id = id,
        .script_url = url("https://example.com/worker.js"sv),
        .type = Web::HTML::WorkerType::Classic,
        .state = state,
        .set_of_event_types_to_handle = { "install"_string, "a\nb, \"c\""_string },
        .top_level_origin = url("https://top.example"sv).origin(),
    };
}

static ServiceWorkerStore::Registration registration(ServiceWorkerRegistrationId id, StringView scope)
{
    return {
        .id = id,
        .storage_key_origin = url("https://example.com"sv).origin(),
        .top_level_site = "https://top.example"_utf16,
        .has_cross_site_ancestor = true,
        .scope_url = url(scope),
        .update_via_cache = ServiceWorkerUpdateViaCache::None,
        .navigation_preload_enabled = true,
        .navigation_preload_header_value = ByteString { "a \xff value"sv },
        .last_update_check_time = UnixDateTime::from_milliseconds_since_epoch(2000),
        .last_write = UnixDateTime::from_milliseconds_since_epoch(1000),
        .waiting_worker = {},
        .active_worker = {},
    };
}

static Vector<ServiceWorkerScriptResource> script_resources()
{
    Vector<ServiceWorkerScriptResource> resources;
    resources.append({
        .url = url("https://example.com/worker.js"sv),
        .response_url = {},
        .status = 200,
        .header_list = { { "Content-Type"sv, "text/javascript"sv }, { "X-Empty"sv, ""sv }, { "X-Bytes"sv, ByteString { "\xff\x00\xfe"sv } } },
        .body = MUST(ByteBuffer::copy("importScripts('imported.js');"sv.bytes())),
    });
    resources.append({
        .url = url("https://example.com/imported.js"sv),
        .response_url = url("https://example.com/redirected/imported.js"sv),
        .status = 203,
        .header_list = {},
        .body = {},
        .is_cors_cross_origin = true,
    });
    return resources;
}

static void expect_same_script_resources(Vector<ServiceWorkerScriptResource> const& actual, Vector<ServiceWorkerScriptResource> const& expected)
{
    EXPECT_EQ(actual.size(), expected.size());
    for (size_t i = 0; i < min(actual.size(), expected.size()); ++i) {
        EXPECT_EQ(actual[i].url, expected[i].url);
        EXPECT_EQ(actual[i].response_url, expected[i].response_url);
        EXPECT_EQ(actual[i].status, expected[i].status);
        EXPECT_EQ(actual[i].body.bytes(), expected[i].body.bytes());
        EXPECT_EQ(actual[i].is_cors_cross_origin, expected[i].is_cors_cross_origin);
        EXPECT_EQ(actual[i].header_list.size(), expected[i].header_list.size());
        for (size_t j = 0; j < min(actual[i].header_list.size(), expected[i].header_list.size()); ++j) {
            EXPECT_EQ(actual[i].header_list[j].name, expected[i].header_list[j].name);
            EXPECT_EQ(actual[i].header_list[j].value, expected[i].header_list[j].value);
        }
    }
}

TEST_CASE(registrations_outlive_the_store_that_wrote_them)
{
    auto database = create_database();
    auto first = registration(3, "https://example.com/first/"sv);
    first.waiting_worker = worker(7, ServiceWorkerState::Installed);
    first.active_worker = worker(5, ServiceWorkerState::Activated);
    auto second = registration(4, "https://example.com/second/"sv);
    second.top_level_site = {};
    second.has_cross_site_ancestor = false;
    second.update_via_cache = ServiceWorkerUpdateViaCache::All;
    second.navigation_preload_enabled = false;
    second.navigation_preload_header_value = "true"sv;
    second.last_update_check_time = {};
    second.active_worker = worker(9, ServiceWorkerState::Activating);
    second.active_worker->type = Web::HTML::WorkerType::Module;
    second.active_worker->top_level_origin = {};
    second.active_worker->set_of_event_types_to_handle = {};

    Test::TemporaryDirectory temporary_directory { "TestServiceWorkerStore"sv };
    auto const& directory = temporary_directory.path().string();

    {
        auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database, directory));
        auto resources = script_resources();
        Array new_script_resources {
            ServiceWorkerStore::NewScriptResources { .worker_id = 7, .script_resources = resources },
            ServiceWorkerStore::NewScriptResources { .worker_id = 5, .script_resources = resources.span().trim(1) },
        };
        TRY_OR_FAIL(store->put_registration(first, new_script_resources));
        TRY_OR_FAIL(store->put_registration(second));
    }

    auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database, directory));
    auto stored = TRY_OR_FAIL(store->load_registrations());
    EXPECT_EQ(stored.registrations.size(), 2u);
    EXPECT(stored.registrations[0] == first);
    EXPECT(stored.registrations[1] == second);
    EXPECT_EQ(stored.greatest_registration_id, 4u);
    EXPECT_EQ(stored.greatest_service_worker_id, 9u);

    expect_same_script_resources(TRY_OR_FAIL(store->load_script_resources(7)), script_resources());
    EXPECT_EQ(TRY_OR_FAIL(store->load_script_resources(5)).size(), 1u);
    EXPECT_EQ(TRY_OR_FAIL(store->load_script_resources(9)).size(), 0u);
}

TEST_CASE(the_size_of_a_workers_stored_scripts_is_the_sum_of_their_stored_sizes)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));
    auto resources = script_resources();
    auto stored_registration = registration(1, "https://example.com/"sv);
    stored_registration.active_worker = worker(1, ServiceWorkerState::Activated);
    Array new_script_resources { ServiceWorkerStore::NewScriptResources { .worker_id = 1, .script_resources = resources } };
    TRY_OR_FAIL(store->put_registration(stored_registration, new_script_resources));

    u64 sum = 0;
    for (auto const& resource : resources)
        sum += ServiceWorkerStore::stored_size_of(resource);
    EXPECT(sum > resources[0].body.size());
    EXPECT_EQ(TRY_OR_FAIL(store->size_of_script_resources(1)), sum);
    EXPECT_EQ(TRY_OR_FAIL(store->size_of_script_resources(2)), 0u);
}

static void execute(Database::Database& database, StringView sql)
{
    auto statement = TRY_OR_FAIL(database.prepare_statement(sql));
    database.execute_statement(statement, {});
}

static void write_file(ByteString const& path, ReadonlyBytes bytes)
{
    auto file = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Write));
    TRY_OR_FAIL(file->write_until_depleted(bytes));
}

// The tests that read fixed rows and files hold them as stores wrote them to profiles, which every later store must
// read as they were written.
TEST_CASE(a_registration_is_read_from_fixed_rows)
{
    auto database = create_database();
    execute(*database, "INSERT INTO ServiceWorkerRegistrations VALUES (3, 'https://example.com', 'https://top.example', 1, 'https://example.com/scope/', 2, 1000, 1, X'6120FF2076616C7565', 2000);"sv);
    execute(*database, R"sql(INSERT INTO ServiceWorkers VALUES (5, 3, 1, 'https://example.com/worker.js', 0, 2, '["install","a\nb, \"c\""]', 'https://top.example');)sql"sv);
    execute(*database, "INSERT INTO ServiceWorkers VALUES (7, 3, 0, 'https://example.com/worker.js', 0, 0, '[]', '');"sv);
    execute(*database, "INSERT INTO ServiceWorkerRegistrations VALUES (4, 'https://example.com', '', 0, 'https://example.com/other/', 1, 1000, 0, X'74727565', NULL);"sv);
    execute(*database, R"sql(INSERT INTO ServiceWorkers VALUES (9, 4, 1, 'https://example.com/worker.js', 1, 1, '["install","a\nb, \"c\""]', 'https://top.example');)sql"sv);

    auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));
    auto stored = TRY_OR_FAIL(store->load_registrations());

    auto first = registration(3, "https://example.com/scope/"sv);
    first.active_worker = worker(5, ServiceWorkerState::Activated);
    first.waiting_worker = worker(7, ServiceWorkerState::Installed);
    first.waiting_worker->set_of_event_types_to_handle = {};
    first.waiting_worker->top_level_origin = {};
    auto second = registration(4, "https://example.com/other/"sv);
    second.top_level_site = {};
    second.has_cross_site_ancestor = false;
    second.update_via_cache = ServiceWorkerUpdateViaCache::All;
    second.navigation_preload_enabled = false;
    second.navigation_preload_header_value = "true"sv;
    second.last_update_check_time = {};
    second.active_worker = worker(9, ServiceWorkerState::Activating);
    second.active_worker->type = Web::HTML::WorkerType::Module;

    EXPECT_EQ(stored.registrations.size(), 2u);
    EXPECT(stored.registrations[0] == first);
    EXPECT(stored.registrations[1] == second);
    EXPECT_EQ(stored.greatest_registration_id, 4u);
    EXPECT_EQ(stored.greatest_service_worker_id, 9u);
}

TEST_CASE(the_update_via_cache_modes_keep_their_numbers)
{
    auto database = create_database();
    Array update_via_cache_modes { ServiceWorkerUpdateViaCache::Imports, ServiceWorkerUpdateViaCache::All, ServiceWorkerUpdateViaCache::None };
    for (size_t number = 0; number < update_via_cache_modes.size(); ++number) {
        execute(*database, ByteString::formatted("INSERT INTO ServiceWorkerRegistrations VALUES ({}, 'https://example.com', '', 0, 'https://example.com/{}/', {}, 0, 0, X'', NULL);", number + 1, number, number));
        execute(*database, ByteString::formatted("INSERT INTO ServiceWorkers VALUES ({}, {}, 1, 'https://example.com/worker.js', 0, 2, '[]', '');", number + 1, number + 1));
    }

    auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));
    auto stored = TRY_OR_FAIL(store->load_registrations());
    EXPECT_EQ(stored.registrations.size(), update_via_cache_modes.size());
    for (size_t number = 0; number < min(stored.registrations.size(), update_via_cache_modes.size()); ++number)
        EXPECT(stored.registrations[number].update_via_cache == update_via_cache_modes[number]);
}

TEST_CASE(scripts_are_read_from_fixed_rows_and_files)
{
    auto database = create_database();
    Test::TemporaryDirectory temporary_directory { "TestServiceWorkerStore"sv };
    auto const& directory = temporary_directory.path().string();
    TRY_OR_FAIL(Core::Directory::create(ByteString::formatted("{}/Scripts", directory), Core::Directory::CreateDirectories::Yes));
    write_file(ByteString::formatted("{}/Scripts/4", directory), "importScripts('imported.js');"sv.bytes());
    write_file(ByteString::formatted("{}/Scripts/6", directory), {});

    execute(*database, "INSERT INTO ServiceWorkerScriptResources VALUES (5, 0, 'https://example.com/worker.js', 200, X'0C000000436F6E74656E742D547970650F000000746578742F6A61766173637269707407000000582D456D7074790000000007000000582D427974657303000000FF00FE', 4, 29, '', 0);"sv);
    execute(*database, "INSERT INTO ServiceWorkerScriptResources VALUES (5, 1, 'https://example.com/imported.js', 203, X'', 6, 0, 'https://example.com/redirected/imported.js', 1);"sv);

    auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database, directory));
    expect_same_script_resources(TRY_OR_FAIL(store->load_script_resources(5)), script_resources());

    // The URLs, the stored header list, the body and the response URL of each.
    EXPECT_EQ(TRY_OR_FAIL(store->size_of_script_resources(5)), 29u + 68u + 29u + 31u + 42u);
}

TEST_CASE(a_worker_that_left_its_registration_goes_with_its_scripts)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));
    auto resources = script_resources();

    auto stored_registration = registration(1, "https://example.com/"sv);
    stored_registration.active_worker = worker(1, ServiceWorkerState::Activated);
    stored_registration.waiting_worker = worker(2, ServiceWorkerState::Installed);
    Array script_resources_of_both {
        ServiceWorkerStore::NewScriptResources { .worker_id = 1, .script_resources = resources },
        ServiceWorkerStore::NewScriptResources { .worker_id = 2, .script_resources = resources },
    };
    TRY_OR_FAIL(store->put_registration(stored_registration, script_resources_of_both));

    stored_registration.active_worker = worker(2, ServiceWorkerState::Activating);
    stored_registration.waiting_worker = {};
    TRY_OR_FAIL(store->put_registration(stored_registration));

    auto stored = TRY_OR_FAIL(store->load_registrations());
    EXPECT_EQ(stored.registrations.size(), 1u);
    EXPECT(stored.registrations[0] == stored_registration);
    EXPECT_EQ(TRY_OR_FAIL(store->load_script_resources(1)).size(), 0u);
    expect_same_script_resources(TRY_OR_FAIL(store->load_script_resources(2)), resources);
    EXPECT_EQ(stored.greatest_service_worker_id, 2u);
}

TEST_CASE(a_deleted_registration_takes_its_workers_and_scripts)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));
    auto resources = script_resources();

    auto deleted = registration(1, "https://example.com/deleted/"sv);
    deleted.active_worker = worker(1, ServiceWorkerState::Activated);
    auto kept = registration(2, "https://example.com/kept/"sv);
    kept.active_worker = worker(2, ServiceWorkerState::Activated);
    Array script_resources_of_deleted { ServiceWorkerStore::NewScriptResources { .worker_id = 1, .script_resources = resources } };
    Array script_resources_of_kept { ServiceWorkerStore::NewScriptResources { .worker_id = 2, .script_resources = resources } };
    TRY_OR_FAIL(store->put_registration(deleted, script_resources_of_deleted));
    TRY_OR_FAIL(store->put_registration(kept, script_resources_of_kept));

    TRY_OR_FAIL(store->delete_registration(1));

    auto stored = TRY_OR_FAIL(store->load_registrations());
    EXPECT_EQ(stored.registrations.size(), 1u);
    EXPECT(stored.registrations[0] == kept);
    EXPECT_EQ(TRY_OR_FAIL(store->load_script_resources(1)).size(), 0u);
    expect_same_script_resources(TRY_OR_FAIL(store->load_script_resources(2)), resources);
}

TEST_CASE(a_registration_whose_rows_cannot_be_read_is_left_out)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));

    auto readable = registration(1, "https://example.com/readable/"sv);
    readable.active_worker = worker(1, ServiceWorkerState::Activated);
    TRY_OR_FAIL(store->put_registration(readable));

    auto insert = [&](StringView sql) {
        auto statement = TRY_OR_FAIL(database->prepare_statement(sql));
        database->execute_statement(statement, {});
    };

    insert("INSERT INTO ServiceWorkerRegistrations VALUES (2, 'https://example.com', '', 0, 'https://example.com/no-worker/', 0, 0, 0, X'', NULL);"sv);

    insert("INSERT INTO ServiceWorkerRegistrations VALUES (3, 'https://example.com', '', 0, 'not a url', 0, 0, 0, X'', NULL);"sv);
    insert("INSERT INTO ServiceWorkers VALUES (3, 3, 1, 'https://example.com/worker.js', 0, 2, '[]', '');"sv);

    insert("INSERT INTO ServiceWorkerRegistrations VALUES (4, 'https://example.com', '', 0, 'https://example.com/state/', 0, 0, 0, X'', NULL);"sv);
    insert("INSERT INTO ServiceWorkers VALUES (4, 4, 1, 'https://example.com/worker.js', 0, 0, '[]', '');"sv);

    insert("INSERT INTO ServiceWorkerRegistrations VALUES (5, 'https://example.com', '', 0, 'https://example.com/two/', 0, 0, 0, X'', NULL);"sv);
    insert("INSERT INTO ServiceWorkers VALUES (5, 5, 1, 'https://example.com/worker.js', 0, 2, '[]', '');"sv);
    insert("INSERT INTO ServiceWorkers VALUES (6, 5, 1, 'https://example.com/worker.js', 0, 2, '[]', '');"sv);

    insert("INSERT INTO ServiceWorkerRegistrations VALUES (7, 'https://example.com', '', 0, 'https://example.com/events/', 0, 0, 0, X'', NULL);"sv);
    insert("INSERT INTO ServiceWorkers VALUES (7, 7, 1, 'https://example.com/worker.js', 0, 2, '{}', '');"sv);

    auto stored = TRY_OR_FAIL(store->load_registrations());
    EXPECT_EQ(stored.registrations.size(), 1u);
    EXPECT(stored.registrations[0] == readable);
    EXPECT_EQ(stored.greatest_registration_id, 7u);
    EXPECT_EQ(stored.greatest_service_worker_id, 7u);
}

TEST_CASE(a_script_whose_header_list_is_cut_short_cannot_be_read)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));

    auto statement = TRY_OR_FAIL(database->prepare_statement("INSERT INTO ServiceWorkerScriptResources VALUES (1, 0, 'https://example.com/worker.js', 200, X'0500000041', 1, 0, '', 0);"sv));
    database->execute_statement(statement, {});

    EXPECT(store->load_script_resources(1).is_error());
}

TEST_CASE(the_body_of_a_script_is_a_file_that_goes_with_its_row)
{
    auto database = create_database();
    Test::TemporaryDirectory temporary_directory { "TestServiceWorkerStore"sv };
    auto const& directory = temporary_directory.path().string();
    auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database, directory));
    auto resources = script_resources();

    auto stored_registration = registration(1, "https://example.com/"sv);
    stored_registration.active_worker = worker(1, ServiceWorkerState::Activated);
    Array first_script_resources { ServiceWorkerStore::NewScriptResources { .worker_id = 1, .script_resources = resources } };
    TRY_OR_FAIL(store->put_registration(stored_registration, first_script_resources));
    EXPECT_EQ(names_of_script_files(directory).size(), resources.size());

    Array second_script_resources { ServiceWorkerStore::NewScriptResources { .worker_id = 1, .script_resources = resources.span().trim(1) } };
    TRY_OR_FAIL(store->put_registration(stored_registration, second_script_resources));
    auto names = names_of_script_files(directory);
    EXPECT_EQ(names.size(), 1u);
    EXPECT_EQ(names[0], ByteString::number(resources.size() + 1));
    EXPECT_EQ(TRY_OR_FAIL(store->load_script_resources(1)).size(), 1u);

    TRY_OR_FAIL(store->delete_registration(1));
    EXPECT(names_of_script_files(directory).is_empty());
}

TEST_CASE(a_script_whose_file_is_cut_short_cannot_be_read)
{
    auto database = create_database();
    Test::TemporaryDirectory temporary_directory { "TestServiceWorkerStore"sv };
    auto const& directory = temporary_directory.path().string();
    auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database, directory));
    auto resources = script_resources();

    auto stored_registration = registration(1, "https://example.com/"sv);
    stored_registration.active_worker = worker(1, ServiceWorkerState::Activated);
    Array new_script_resources { ServiceWorkerStore::NewScriptResources { .worker_id = 1, .script_resources = resources.span().trim(1) } };
    TRY_OR_FAIL(store->put_registration(stored_registration, new_script_resources));
    EXPECT(!store->load_script_resources(1).is_error());

    auto file = TRY_OR_FAIL(Core::File::open(ByteString::formatted("{}/Scripts/1", directory), Core::File::OpenMode::Write | Core::File::OpenMode::Truncate));
    file->close();
    EXPECT(store->load_script_resources(1).is_error());
}

TEST_CASE(files_that_no_script_names_are_removed_when_the_store_starts)
{
    auto database = create_database();
    Test::TemporaryDirectory temporary_directory { "TestServiceWorkerStore"sv };
    auto const& directory = temporary_directory.path().string();
    auto resources = script_resources();

    auto stored_registration = registration(1, "https://example.com/"sv);
    stored_registration.active_worker = worker(1, ServiceWorkerState::Activated);
    {
        auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database, directory));
        Array new_script_resources { ServiceWorkerStore::NewScriptResources { .worker_id = 1, .script_resources = resources.span().trim(1) } };
        TRY_OR_FAIL(store->put_registration(stored_registration, new_script_resources));
    }

    for (auto name : { "40"sv, "41.partial"sv }) {
        auto file = TRY_OR_FAIL(Core::File::open(ByteString::formatted("{}/Scripts/{}", directory, name), Core::File::OpenMode::Write));
        file->close();
    }

    auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database, directory));
    auto names = names_of_script_files(directory);
    EXPECT_EQ(names.size(), 1u);
    EXPECT_EQ(names[0], "1"sv);

    Array new_script_resources { ServiceWorkerStore::NewScriptResources { .worker_id = 1, .script_resources = resources.span().trim(1) } };
    TRY_OR_FAIL(store->put_registration(stored_registration, new_script_resources));
    names = names_of_script_files(directory);
    EXPECT_EQ(names.size(), 1u);
    EXPECT_EQ(names[0], "41"sv);
}

TEST_CASE(sizes_count_the_registrations_written_since_a_time)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));
    auto resources = script_resources();

    auto old_registration = registration(1, "https://example.com/old/"sv);
    old_registration.active_worker = worker(1, ServiceWorkerState::Activated);
    old_registration.last_write = UnixDateTime::from_milliseconds_since_epoch(1000);
    auto new_registration = registration(2, "https://example.com/new/"sv);
    new_registration.active_worker = worker(2, ServiceWorkerState::Activated);
    new_registration.last_write = UnixDateTime::from_milliseconds_since_epoch(5000);
    Array script_resources_of_old { ServiceWorkerStore::NewScriptResources { .worker_id = 1, .script_resources = resources } };
    Array script_resources_of_new { ServiceWorkerStore::NewScriptResources { .worker_id = 2, .script_resources = resources.span().trim(1) } };
    TRY_OR_FAIL(store->put_registration(old_registration, script_resources_of_old));
    TRY_OR_FAIL(store->put_registration(new_registration, script_resources_of_new));

    auto sizes = store->estimate_size_written_since(UnixDateTime::from_milliseconds_since_epoch(5000));
    EXPECT(sizes.since_requested_time > resources[0].body.size());
    EXPECT(sizes.total > sizes.since_requested_time);
    EXPECT_EQ(store->estimate_size_written_since(UnixDateTime::from_milliseconds_since_epoch(6000)).since_requested_time, 0u);
    EXPECT_EQ(store->estimate_size_written_since(UnixDateTime::from_milliseconds_since_epoch(0)).since_requested_time, sizes.total);
}

TEST_CASE(the_schema_can_be_checked_and_applied_again)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(ServiceWorkerStore::migrate_schema(*database, Database::MigrationMode::CheckOnly)), Database::MigrationOutcome::Success);
    EXPECT_EQ(TRY_OR_FAIL(ServiceWorkerStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    EXPECT_EQ(TRY_OR_FAIL(ServiceWorkerStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
}

static Vector<ByteString> names_of_body_files(ByteString const& directory)
{
    Vector<ByteString> names;
    Core::DirIterator iterator { ByteString::formatted("{}/Caches", directory), Core::DirIterator::SkipParentAndBaseDir };
    while (iterator.has_next())
        names.append(iterator.next_path());
    quick_sort(names);
    return names;
}

static ServiceWorkerCacheStore::Cache cache(CacheId id, Utf16String name, i64 last_write = 1000)
{
    return {
        .id = id,
        .storage_key_origin = url("https://example.com"sv).origin(),
        .top_level_site = "https://top.example"_utf16,
        .has_cross_site_ancestor = true,
        .name = move(name),
        .last_write = UnixDateTime::from_milliseconds_since_epoch(last_write),
    };
}

static FetchEventRequest plain_request(StringView request_url)
{
    FetchEventRequest request {
        .method = "GET"sv,
        .url_list = { url(request_url) },
        .redirect_chain = {},
        .origin = {},
        .header_list = {},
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
    return request;
}

static bool are_the_same(Vector<HTTP::Header> const& a, Vector<HTTP::Header> const& b)
{
    if (a.size() != b.size())
        return false;
    for (size_t i = 0; i < a.size(); ++i) {
        if (a[i].name != b[i].name || a[i].value != b[i].value)
            return false;
    }
    return true;
}

static FetchEventRequest request(StringView request_url)
{
    auto request = plain_request(request_url);
    request.url_list = { url("https://example.com/redirected-from"sv), url(request_url) };
    request.redirect_chain = { url("https://example.com/redirected-before"sv) };
    request.origin = url("https://initiator.example"sv).origin();
    request.header_list = { HTTP::Header { "Accept"sv, "text/\xff"sv }, HTTP::Header { "X-Empty"sv, ""sv } };
    request.destination = Web::Fetch::Infrastructure::Request::Destination::Image;
    request.mode = Web::Fetch::Infrastructure::Request::Mode::CORS;
    request.credentials_mode = Web::Fetch::Infrastructure::Request::CredentialsMode::Include;
    request.cache_mode = HTTP::CacheMode::NoCache;
    request.redirect_mode = Web::Fetch::Infrastructure::Request::RedirectMode::Manual;
    request.referrer = url("https://referrer.example/page"sv);
    request.referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::UnsafeURL;
    request.integrity_metadata = "sha256-abc"_string;
    request.keepalive = true;
    request.reload_navigation = true;
    request.history_navigation = true;
    return request;
}

static FetchEventResponse response()
{
    FetchEventResponse response;
    response.type = Web::Fetch::Infrastructure::Response::Type::CORS;
    response.status = 203;
    response.status_message = ByteString { "Non-\xff"sv };
    response.header_list = { HTTP::Header { "Content-Type"sv, "text/plain"sv }, HTTP::Header { "Vary"sv, "Accept"sv } };
    response.url_list = { url("https://example.com/a"sv), url("https://cdn.example/a"sv) };
    response.cors_exposed_header_name_list = { "X-One"sv, "X-Two"sv };
    response.range_requested = true;
    response.request_includes_credentials = false;
    response.timing_allow_passed = true;
    response.redirect_taint = Web::Fetch::Infrastructure::RedirectTaint::CrossSite;
    return response;
}

static void put_item(ServiceWorkerCacheStore& store, CacheId cache_id, ServiceWorkerCacheStore::ItemId item_id, FetchEventRequest const& request, FetchEventResponse const& response, Optional<StringView> body, i64 last_write = 1000, u64 charged_size = 0)
{
    Array new_items { ServiceWorkerCacheStore::NewItem {
        .id = item_id,
        .request = request,
        .response = response,
        .body = body.map([](auto body) { return body.bytes(); }),
        .charged_size = charged_size,
    } };
    TRY_OR_FAIL(store.change_items(cache_id, {}, new_items, UnixDateTime::from_milliseconds_since_epoch(last_write)));
}

static bool body_is(ServiceWorkerCacheStore& store, ServiceWorkerCacheStore::ItemId item_id, StringView expected)
{
    auto body = store.load_body(item_id);
    return !body.is_error() && body.value().bytes() == expected.bytes();
}

TEST_CASE(caches_outlive_the_store_that_wrote_them)
{
    auto database = create_database();

    char16_t const name_code_units[] = { u'n', 0xd800, u'!' };
    auto lone_surrogate_name = Utf16String::from_utf16(Utf16View { name_code_units, 3 });
    {
        auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
        TRY_OR_FAIL(store->put_cache(cache(3, "first"_utf16)));
        auto without_site = cache(5, lone_surrogate_name, 2000);
        without_site.top_level_site = {};
        without_site.has_cross_site_ancestor = false;
        TRY_OR_FAIL(store->put_cache(without_site));
    }

    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    auto stored = TRY_OR_FAIL(store->load_caches());
    EXPECT_EQ(stored.greatest_cache_id, 5u);
    EXPECT_EQ(stored.greatest_item_id, 0u);
    EXPECT_EQ(stored.caches.size(), 2u);
    EXPECT_EQ(stored.caches[0].id, 3u);
    EXPECT(stored.caches[0].storage_key_origin.is_same_origin(url("https://example.com"sv).origin()));
    EXPECT(stored.caches[0].top_level_site == "https://top.example"_utf16);
    EXPECT(stored.caches[0].has_cross_site_ancestor);
    EXPECT_EQ(stored.caches[0].name, "first"_utf16);
    EXPECT(stored.caches[0].last_write == UnixDateTime::from_milliseconds_since_epoch(1000));
    EXPECT_EQ(stored.caches[1].id, 5u);
    EXPECT(!stored.caches[1].top_level_site.has_value());
    EXPECT(!stored.caches[1].has_cross_site_ancestor);
    EXPECT_EQ(stored.caches[1].name, lone_surrogate_name);
    EXPECT(stored.caches[1].last_write == UnixDateTime::from_milliseconds_since_epoch(2000));
}

TEST_CASE(an_item_is_read_as_it_was_written)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    TRY_OR_FAIL(store->put_cache(cache(1, "cache"_utf16)));

    auto written_request = request("https://example.com/a"sv);
    auto written_response = response();
    put_item(*store, 1, 7, written_request, written_response, "the body \xff"sv, 3000);

    auto plain = plain_request("https://example.com/b"sv);
    FetchEventResponse plain_response;
    put_item(*store, 1, 8, plain, plain_response, {});

    auto stored = TRY_OR_FAIL(store->load_caches());
    EXPECT_EQ(stored.greatest_item_id, 8u);
    EXPECT(stored.caches[0].last_write == UnixDateTime::from_milliseconds_since_epoch(1000));

    auto items = TRY_OR_FAIL(store->load_items(1));
    EXPECT_EQ(items.size(), 2u);
    EXPECT_EQ(items[0].id, 7u);
    EXPECT(items[0].has_body);
    EXPECT(body_is(*store, 7, "the body \xff"sv));

    auto const& read_request = items[0].request;
    EXPECT_EQ(read_request.method, written_request.method);
    EXPECT(read_request.url_list == written_request.url_list);
    EXPECT(read_request.redirect_chain == written_request.redirect_chain);
    EXPECT(read_request.origin.has_value() && read_request.origin->is_same_origin(*written_request.origin));
    EXPECT(are_the_same(read_request.header_list, written_request.header_list));
    EXPECT(!read_request.body.has_value());
    EXPECT(read_request.destination == written_request.destination);
    EXPECT(read_request.mode == written_request.mode);
    EXPECT(read_request.credentials_mode == written_request.credentials_mode);
    EXPECT(read_request.cache_mode == written_request.cache_mode);
    EXPECT(read_request.redirect_mode == written_request.redirect_mode);
    EXPECT(read_request.referrer.has<URL::URL>() && read_request.referrer.get<URL::URL>() == written_request.referrer.get<URL::URL>());
    EXPECT(read_request.referrer_policy == written_request.referrer_policy);
    EXPECT_EQ(read_request.integrity_metadata, written_request.integrity_metadata);
    EXPECT(read_request.keepalive);
    EXPECT(read_request.reload_navigation);
    EXPECT(read_request.history_navigation);

    auto const& read_response = items[0].response;
    EXPECT(read_response.type == written_response.type);
    EXPECT_EQ(read_response.status, written_response.status);
    EXPECT_EQ(read_response.status_message, written_response.status_message);
    EXPECT(are_the_same(read_response.header_list, written_response.header_list));
    EXPECT(read_response.url_list == written_response.url_list);
    EXPECT(read_response.cors_exposed_header_name_list == written_response.cors_exposed_header_name_list);
    EXPECT(read_response.range_requested);
    EXPECT(!read_response.request_includes_credentials);
    EXPECT(read_response.timing_allow_passed);
    EXPECT(read_response.redirect_taint == written_response.redirect_taint);

    EXPECT_EQ(items[1].id, 8u);
    EXPECT(!items[1].has_body);
    EXPECT(store->load_body(8).is_error());
    EXPECT(!items[1].request.origin.has_value());
    EXPECT(!items[1].request.destination.has_value());
    EXPECT(items[1].request.referrer.has<Web::Fetch::Infrastructure::RequestReferrer>());
    EXPECT(items[1].request.header_list.is_empty());
    EXPECT(items[1].response.type == plain_response.type);
    EXPECT_EQ(items[1].response.status, plain_response.status);
    EXPECT(items[1].response.url_list.is_empty());
    EXPECT(items[1].response.request_includes_credentials);
}

TEST_CASE(the_referrer_and_the_origin_of_a_request_keep_what_they_stand_for)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));

    auto with_client_referrer = request("https://example.com/a"sv);
    with_client_referrer.referrer = Web::Fetch::Infrastructure::RequestReferrer::Client;
    with_client_referrer.origin = URL::Origin::create_opaque();
    put_item(*store, 1, 1, with_client_referrer, response(), {});

    auto without_referrer = request("https://example.com/b"sv);
    without_referrer.referrer = Web::Fetch::Infrastructure::RequestReferrer::NoReferrer;
    put_item(*store, 1, 2, without_referrer, response(), {});

    auto items = TRY_OR_FAIL(store->load_items(1));
    EXPECT_EQ(items.size(), 2u);
    EXPECT(items[0].request.referrer.get<Web::Fetch::Infrastructure::RequestReferrer>() == Web::Fetch::Infrastructure::RequestReferrer::Client);
    EXPECT(items[0].request.origin.has_value() && items[0].request.origin->is_opaque());
    EXPECT(items[1].request.referrer.get<Web::Fetch::Infrastructure::RequestReferrer>() == Web::Fetch::Infrastructure::RequestReferrer::NoReferrer);
}

TEST_CASE(a_change_removes_and_appends_items_together)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    TRY_OR_FAIL(store->put_cache(cache(1, "cache"_utf16)));
    TRY_OR_FAIL(store->put_cache(cache(2, "other"_utf16)));
    put_item(*store, 1, 1, request("https://example.com/a"sv), response(), "a"sv);
    put_item(*store, 1, 2, request("https://example.com/b"sv), response(), "b"sv);
    put_item(*store, 2, 3, request("https://example.com/c"sv), response(), "c"sv);

    auto new_request = request("https://example.com/d"sv);
    auto new_response = response();
    Array removed_items { ServiceWorkerCacheStore::ItemId { 1 }, ServiceWorkerCacheStore::ItemId { 3 } };
    Array new_items { ServiceWorkerCacheStore::NewItem { .id = 4, .request = new_request, .response = new_response, .body = "d"sv.bytes() } };
    TRY_OR_FAIL(store->change_items(1, removed_items, new_items, UnixDateTime::from_milliseconds_since_epoch(9000)));

    auto items = TRY_OR_FAIL(store->load_items(1));
    EXPECT_EQ(items.size(), 2u);
    EXPECT_EQ(items[0].id, 2u);
    EXPECT_EQ(items[1].id, 4u);
    EXPECT(store->load_body(1).is_error());
    EXPECT(body_is(*store, 4, "d"sv));
    EXPECT_EQ(TRY_OR_FAIL(store->load_items(2)).size(), 1u);
    EXPECT(body_is(*store, 3, "c"sv));

    auto stored = TRY_OR_FAIL(store->load_caches());
    EXPECT(stored.caches[0].last_write == UnixDateTime::from_milliseconds_since_epoch(9000));
    EXPECT(stored.caches[1].last_write == UnixDateTime::from_milliseconds_since_epoch(1000));

    Array removed_again { ServiceWorkerCacheStore::ItemId { 2 } };
    Array clashing_items { ServiceWorkerCacheStore::NewItem { .id = 4, .request = new_request, .response = new_response, .body = {} } };
    EXPECT(store->change_items(1, removed_again, clashing_items, UnixDateTime::from_milliseconds_since_epoch(9500)).is_error());
    EXPECT_EQ(TRY_OR_FAIL(store->load_items(1)).size(), 2u);
    EXPECT(body_is(*store, 2, "b"sv));
}

TEST_CASE(the_body_of_a_response_is_a_file_that_outlives_the_store_and_goes_with_its_item)
{
    auto database = create_database();
    Test::TemporaryDirectory temporary_directory { "TestServiceWorkerCacheStore"sv };
    auto const& directory = temporary_directory.path().string();

    {
        auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database, directory));
        TRY_OR_FAIL(store->put_cache(cache(1, "cache"_utf16)));
        TRY_OR_FAIL(store->put_cache(cache(2, "other"_utf16)));
        put_item(*store, 1, 1, request("https://example.com/a"sv), response(), "a"sv);
        put_item(*store, 1, 2, request("https://example.com/b"sv), response(), {});
        put_item(*store, 2, 3, request("https://example.com/c"sv), response(), "c"sv);
        EXPECT_EQ(names_of_body_files(directory), (Vector<ByteString> { "1"sv, "3"sv }));
    }

    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database, directory));
    EXPECT(body_is(*store, 1, "a"sv));
    EXPECT(store->load_body(2).is_error());
    EXPECT(body_is(*store, 3, "c"sv));

    auto new_request = request("https://example.com/d"sv);
    auto new_response = response();
    Array removed_items { ServiceWorkerCacheStore::ItemId { 1 } };
    Array new_items { ServiceWorkerCacheStore::NewItem { .id = 4, .request = new_request, .response = new_response, .body = "d"sv.bytes() } };
    TRY_OR_FAIL(store->change_items(1, removed_items, new_items, UnixDateTime::from_milliseconds_since_epoch(2000)));
    EXPECT_EQ(names_of_body_files(directory), (Vector<ByteString> { "3"sv, "4"sv }));

    Array clashing_items { ServiceWorkerCacheStore::NewItem { .id = 3, .request = new_request, .response = new_response, .body = "x"sv.bytes() } };
    EXPECT(store->change_items(1, {}, clashing_items, UnixDateTime::from_milliseconds_since_epoch(3000)).is_error());
    EXPECT(body_is(*store, 3, "c"sv));

    TRY_OR_FAIL(store->delete_items_of_cache(2));
    EXPECT_EQ(names_of_body_files(directory), (Vector<ByteString> { "4"sv }));
    TRY_OR_FAIL(store->delete_cache(1));
    TRY_OR_FAIL(store->delete_items_of_no_cache());
    EXPECT(names_of_body_files(directory).is_empty());
}

TEST_CASE(a_body_whose_file_is_cut_short_cannot_be_read_and_files_that_no_item_names_are_removed)
{
    auto database = create_database();
    Test::TemporaryDirectory temporary_directory { "TestServiceWorkerCacheStore"sv };
    auto const& directory = temporary_directory.path().string();

    {
        auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database, directory));
        TRY_OR_FAIL(store->put_cache(cache(1, "cache"_utf16)));
        put_item(*store, 1, 1, request("https://example.com/a"sv), response(), "a body"sv);
        put_item(*store, 1, 2, request("https://example.com/b"sv), response(), "b"sv);

        auto file = TRY_OR_FAIL(Core::File::open(ByteString::formatted("{}/Caches/1", directory), Core::File::OpenMode::Write | Core::File::OpenMode::Truncate));
        file->close();
        EXPECT(store->load_body(1).is_error());
        EXPECT(body_is(*store, 2, "b"sv));
    }

    for (auto name : { "40"sv, "41.partial"sv }) {
        auto file = TRY_OR_FAIL(Core::File::open(ByteString::formatted("{}/Caches/{}", directory, name), Core::File::OpenMode::Write));
        file->close();
    }
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database, directory));
    EXPECT_EQ(names_of_body_files(directory), (Vector<ByteString> { "1"sv, "2"sv }));
}

TEST_CASE(an_item_keeps_what_it_is_charged)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    TRY_OR_FAIL(store->put_cache(cache(1, "cache"_utf16)));
    TRY_OR_FAIL(store->put_cache(cache(2, "other"_utf16)));
    put_item(*store, 1, 1, request("https://example.com/a"sv), response(), "a"sv, 1000, 40000);
    put_item(*store, 1, 2, request("https://example.com/b"sv), response(), {}, 1000, 500);
    put_item(*store, 2, 3, request("https://example.com/c"sv), response(), "c"sv, 1000, 7);

    auto items = TRY_OR_FAIL(store->load_items(1));
    EXPECT_EQ(items[0].charged_size, 40000u);
    EXPECT_EQ(items[1].charged_size, 500u);
    EXPECT_EQ(TRY_OR_FAIL(store->charged_size_of_cache(1)), 40500u);
    EXPECT_EQ(TRY_OR_FAIL(store->charged_size_of_cache(2)), 7u);
    EXPECT_EQ(TRY_OR_FAIL(store->charged_size_of_cache(3)), 0u);
}

TEST_CASE(a_request_response_list_outlives_its_name_until_it_is_deleted)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    TRY_OR_FAIL(store->put_cache(cache(1, "kept"_utf16)));
    TRY_OR_FAIL(store->put_cache(cache(2, "deleted"_utf16)));
    TRY_OR_FAIL(store->put_cache(cache(3, "deleted with its items"_utf16)));
    put_item(*store, 1, 1, request("https://example.com/a"sv), response(), "a"sv);
    put_item(*store, 2, 2, request("https://example.com/b"sv), response(), "b"sv);
    put_item(*store, 3, 3, request("https://example.com/c"sv), response(), "c"sv);

    TRY_OR_FAIL(store->delete_cache(2));
    TRY_OR_FAIL(store->delete_cache(3));
    TRY_OR_FAIL(store->delete_items_of_cache(3));
    EXPECT_EQ(TRY_OR_FAIL(store->load_caches()).caches.size(), 1u);
    EXPECT_EQ(TRY_OR_FAIL(store->load_items(2)).size(), 1u);
    EXPECT(body_is(*store, 2, "b"sv));
    EXPECT(TRY_OR_FAIL(store->load_items(3)).is_empty());
    EXPECT(store->load_body(3).is_error());

    EXPECT_EQ(TRY_OR_FAIL(store->load_caches()).greatest_cache_id, 2u);

    TRY_OR_FAIL(store->delete_items_of_no_cache());
    EXPECT(TRY_OR_FAIL(store->load_items(2)).is_empty());
    EXPECT(store->load_body(2).is_error());
    EXPECT_EQ(TRY_OR_FAIL(store->load_items(1)).size(), 1u);
    EXPECT(body_is(*store, 1, "a"sv));
}

TEST_CASE(caches_and_items_whose_rows_cannot_be_read_are_left_out)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    TRY_OR_FAIL(store->put_cache(cache(1, "cache"_utf16)));
    put_item(*store, 1, 1, request("https://example.com/a"sv), response(), "a"sv);
    put_item(*store, 1, 2, request("https://example.com/b"sv), response(), "b"sv);
    put_item(*store, 1, 3, request("https://example.com/c"sv), response(), "c"sv);

    auto execute = [&](StringView sql) {
        auto statement = TRY_OR_FAIL(database->prepare_statement(sql));
        database->execute_statement(statement, {});
    };
    execute("UPDATE ServiceWorkerCacheItems SET request_mode = 99 WHERE id = 1;"sv);
    execute("UPDATE ServiceWorkerCacheItems SET request_url_list = '[]' WHERE id = 2;"sv);
    execute("INSERT INTO ServiceWorkerCaches VALUES (2, 'not an origin', '', 0, X'6100', 1000);"sv);
    execute("INSERT INTO ServiceWorkerCaches VALUES (4, 'https://example.com', '', 0, X'61', 1000);"sv);

    auto items = TRY_OR_FAIL(store->load_items(1));
    EXPECT_EQ(items.size(), 1u);
    EXPECT_EQ(items[0].id, 3u);

    auto stored = TRY_OR_FAIL(store->load_caches());
    EXPECT_EQ(stored.caches.size(), 1u);
    EXPECT_EQ(stored.caches[0].id, 1u);
    EXPECT_EQ(stored.greatest_cache_id, 4u);
}

TEST_CASE(sizes_count_the_caches_written_since_a_time)
{
    auto database = create_database();
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));
    TRY_OR_FAIL(store->put_cache(cache(1, "old"_utf16, 1000)));
    TRY_OR_FAIL(store->put_cache(cache(2, "new"_utf16, 1000)));
    auto old_body = MUST(ByteBuffer::create_zeroed(4096));
    auto new_body = MUST(ByteBuffer::create_zeroed(1024));
    put_item(*store, 1, 1, request("https://example.com/a"sv), response(), StringView { old_body.bytes() }, 1000);
    put_item(*store, 2, 2, request("https://example.com/b"sv), response(), StringView { new_body.bytes() }, 5000);

    auto sizes = store->estimate_size_written_since(UnixDateTime::from_milliseconds_since_epoch(5000));
    EXPECT(sizes.since_requested_time > new_body.size());
    EXPECT(sizes.since_requested_time < old_body.size());
    EXPECT(sizes.total > old_body.size() + new_body.size());
    EXPECT_EQ(store->estimate_size_written_since(UnixDateTime::from_milliseconds_since_epoch(6000)).since_requested_time, 0u);
    EXPECT_EQ(store->estimate_size_written_since(UnixDateTime::from_milliseconds_since_epoch(0)).since_requested_time, sizes.total);
}

TEST_CASE(caches_and_items_are_read_from_fixed_rows_and_files)
{
    auto database = create_database();
    Test::TemporaryDirectory temporary_directory { "TestServiceWorkerCacheStore"sv };
    auto const& directory = temporary_directory.path().string();
    TRY_OR_FAIL(Core::Directory::create(ByteString::formatted("{}/Caches", directory), Core::Directory::CreateDirectories::Yes));
    write_file(ByteString::formatted("{}/Caches/7", directory), "the body \xff"sv.bytes());

    // A cache's name is its UTF-16 code units, little-endian, of which the second is an unpaired surrogate here.
    execute(*database, "INSERT INTO ServiceWorkerCaches VALUES (3, 'https://example.com', 'https://top.example', 1, X'6E0000D82100', 1000);"sv);
    execute(*database, "INSERT INTO ServiceWorkerCaches VALUES (5, 'https://example.com', '', 0, X'', 2000);"sv);
    execute(*database, R"sql(INSERT INTO ServiceWorkerCacheItems VALUES (7, 3, X'474554', '["https://example.com/redirected-from","https://example.com/a"]', '["https://example.com/redirected-before"]', 'https://initiator.example', X'0600000041636365707406000000746578742FFF07000000582D456D70747900000000', 8, 1, 2, 3, 2, 'https://referrer.example/page', 8, 'sha256-abc', 1, 1, 1, 1, 203, X'4E6F6E2DFF', X'0C000000436F6E74656E742D547970650A000000746578742F706C61696E040000005661727906000000416363657074', '["https://example.com/a","https://cdn.example/a"]', X'05000000582D4F6E6505000000582D54776F', 1, 0, 1, 2, 12345, 10, 40000);)sql"sv);
    execute(*database, R"sql(INSERT INTO ServiceWorkerCacheItems VALUES (8, 3, X'474554', '["https://example.com/b"]', '[]', '', X'', 0, 2, 1, 0, 0, '', 0, '', 0, 0, 0, 2, 200, X'', X'', '[]', X'', 0, 1, 0, 0, -1, NULL, 500);)sql"sv);

    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database, directory));
    auto stored = TRY_OR_FAIL(store->load_caches());
    EXPECT_EQ(stored.greatest_cache_id, 5u);
    EXPECT_EQ(stored.greatest_item_id, 8u);
    EXPECT_EQ(stored.caches.size(), 2u);
    char16_t const name_code_units[] = { u'n', 0xd800, u'!' };
    EXPECT_EQ(stored.caches[0].id, 3u);
    EXPECT(stored.caches[0].storage_key_origin.is_same_origin(url("https://example.com"sv).origin()));
    EXPECT(stored.caches[0].top_level_site == "https://top.example"_utf16);
    EXPECT(stored.caches[0].has_cross_site_ancestor);
    EXPECT_EQ(stored.caches[0].name, Utf16String::from_utf16(Utf16View { name_code_units, 3 }));
    EXPECT(stored.caches[0].last_write == UnixDateTime::from_milliseconds_since_epoch(1000));
    EXPECT_EQ(stored.caches[1].id, 5u);
    EXPECT(!stored.caches[1].top_level_site.has_value());
    EXPECT(!stored.caches[1].has_cross_site_ancestor);
    EXPECT(stored.caches[1].name.is_empty());
    EXPECT(stored.caches[1].last_write == UnixDateTime::from_milliseconds_since_epoch(2000));

    auto items = TRY_OR_FAIL(store->load_items(3));
    EXPECT_EQ(items.size(), 2u);
    EXPECT_EQ(items[0].id, 7u);
    EXPECT(items[0].has_body);
    EXPECT_EQ(items[0].charged_size, 40000u);
    EXPECT(body_is(*store, 7, "the body \xff"sv));

    auto expected_request = request("https://example.com/a"sv);
    auto const& read_request = items[0].request;
    EXPECT_EQ(read_request.method, expected_request.method);
    EXPECT(read_request.url_list == expected_request.url_list);
    EXPECT(read_request.redirect_chain == expected_request.redirect_chain);
    EXPECT(read_request.origin.has_value() && read_request.origin->is_same_origin(*expected_request.origin));
    EXPECT(are_the_same(read_request.header_list, expected_request.header_list));
    EXPECT(read_request.destination == expected_request.destination);
    EXPECT(read_request.mode == expected_request.mode);
    EXPECT(read_request.credentials_mode == expected_request.credentials_mode);
    EXPECT(read_request.cache_mode == expected_request.cache_mode);
    EXPECT(read_request.redirect_mode == expected_request.redirect_mode);
    EXPECT(read_request.referrer.has<URL::URL>() && read_request.referrer.get<URL::URL>() == expected_request.referrer.get<URL::URL>());
    EXPECT(read_request.referrer_policy == expected_request.referrer_policy);
    EXPECT_EQ(read_request.integrity_metadata, expected_request.integrity_metadata);
    EXPECT(read_request.keepalive);
    EXPECT(read_request.reload_navigation);
    EXPECT(read_request.history_navigation);

    auto expected_response = response();
    auto const& read_response = items[0].response;
    EXPECT(read_response.type == expected_response.type);
    EXPECT_EQ(read_response.status, expected_response.status);
    EXPECT_EQ(read_response.status_message, expected_response.status_message);
    EXPECT(are_the_same(read_response.header_list, expected_response.header_list));
    EXPECT(read_response.url_list == expected_response.url_list);
    EXPECT(read_response.cors_exposed_header_name_list == expected_response.cors_exposed_header_name_list);
    EXPECT(read_response.range_requested);
    EXPECT(!read_response.request_includes_credentials);
    EXPECT(read_response.timing_allow_passed);
    EXPECT(read_response.redirect_taint == expected_response.redirect_taint);
    EXPECT(read_response.padding == 12345u);

    EXPECT_EQ(items[1].id, 8u);
    EXPECT(!items[1].has_body);
    EXPECT_EQ(items[1].charged_size, 500u);
    EXPECT(!items[1].request.origin.has_value());
    EXPECT(!items[1].request.destination.has_value());
    EXPECT(items[1].request.referrer.has<Web::Fetch::Infrastructure::RequestReferrer>());
    EXPECT(items[1].request.header_list.is_empty());
    EXPECT(items[1].response.type == Web::Fetch::Infrastructure::Response::Type::Default);
    EXPECT_EQ(items[1].response.status, 200u);
    EXPECT(items[1].response.url_list.is_empty());
    EXPECT(items[1].response.request_includes_credentials);
    EXPECT(!items[1].response.padding.has_value());
}

TEST_CASE(the_values_of_an_item_keep_their_numbers)
{
    using Request = Web::Fetch::Infrastructure::Request;
    using Response = Web::Fetch::Infrastructure::Response;
    using ReferrerPolicy = Web::ReferrerPolicy::ReferrerPolicy;
    using RedirectTaint = Web::Fetch::Infrastructure::RedirectTaint;

    auto database = create_database();
    execute(*database, R"sql(INSERT INTO ServiceWorkerCacheItems VALUES (1, 1, X'474554', '["https://example.com/a"]', '[]', '', X'', 0, 2, 1, 0, 0, '', 0, '', 0, 0, 0, 2, 200, X'', X'', '[]', X'', 0, 1, 0, 0, -1, NULL, 0);)sql"sv);
    auto store = TRY_OR_FAIL(ServiceWorkerCacheStore::create(*database));

    // The item, once the column has the number.
    auto item_with = [&](StringView column, size_t number) {
        execute(*database, ByteString::formatted("UPDATE ServiceWorkerCacheItems SET {} = {} WHERE id = 1;", column, number));
        auto items = MUST(store->load_items(1));
        EXPECT_EQ(items.size(), 1u);
        return items.first();
    };

    Array destinations { Request::Destination::Audio, Request::Destination::AudioWorklet, Request::Destination::Document, Request::Destination::Embed, Request::Destination::Font, Request::Destination::Frame, Request::Destination::IFrame, Request::Destination::Image, Request::Destination::JSON, Request::Destination::Manifest, Request::Destination::Object, Request::Destination::PaintWorklet, Request::Destination::Report, Request::Destination::Script, Request::Destination::ServiceWorker, Request::Destination::SharedWorker, Request::Destination::Style, Request::Destination::Text, Request::Destination::Track, Request::Destination::Video, Request::Destination::WebIdentity, Request::Destination::Worker, Request::Destination::XSLT };
    for (size_t index = 0; index < destinations.size(); ++index)
        EXPECT(item_with("request_destination"sv, index + 1).request.destination == destinations[index]);
    EXPECT(!item_with("request_destination"sv, 0).request.destination.has_value());

    Array modes { Request::Mode::SameOrigin, Request::Mode::CORS, Request::Mode::NoCORS, Request::Mode::Navigate, Request::Mode::WebSocket };
    for (size_t number = 0; number < modes.size(); ++number)
        EXPECT(item_with("request_mode"sv, number).request.mode == modes[number]);

    Array credentials_modes { Request::CredentialsMode::Omit, Request::CredentialsMode::SameOrigin, Request::CredentialsMode::Include };
    for (size_t number = 0; number < credentials_modes.size(); ++number)
        EXPECT(item_with("request_credentials_mode"sv, number).request.credentials_mode == credentials_modes[number]);

    Array cache_modes { HTTP::CacheMode::Default, HTTP::CacheMode::NoStore, HTTP::CacheMode::Reload, HTTP::CacheMode::NoCache, HTTP::CacheMode::ForceCache, HTTP::CacheMode::OnlyIfCached };
    for (size_t number = 0; number < cache_modes.size(); ++number)
        EXPECT(item_with("request_cache_mode"sv, number).request.cache_mode == cache_modes[number]);

    Array redirect_modes { Request::RedirectMode::Follow, Request::RedirectMode::Error, Request::RedirectMode::Manual };
    for (size_t number = 0; number < redirect_modes.size(); ++number)
        EXPECT(item_with("request_redirect_mode"sv, number).request.redirect_mode == redirect_modes[number]);

    Array referrer_policies { ReferrerPolicy::EmptyString, ReferrerPolicy::NoReferrer, ReferrerPolicy::NoReferrerWhenDowngrade, ReferrerPolicy::SameOrigin, ReferrerPolicy::Origin, ReferrerPolicy::StrictOrigin, ReferrerPolicy::OriginWhenCrossOrigin, ReferrerPolicy::StrictOriginWhenCrossOrigin, ReferrerPolicy::UnsafeURL };
    for (size_t number = 0; number < referrer_policies.size(); ++number)
        EXPECT(item_with("request_referrer_policy"sv, number).request.referrer_policy == referrer_policies[number]);

    Array response_types { Response::Type::Basic, Response::Type::CORS, Response::Type::Default, Response::Type::Error, Response::Type::Opaque, Response::Type::OpaqueRedirect };
    for (size_t number = 0; number < response_types.size(); ++number)
        EXPECT(item_with("response_type"sv, number).response.type == response_types[number]);

    Array redirect_taints { RedirectTaint::SameOrigin, RedirectTaint::SameSite, RedirectTaint::CrossSite };
    for (size_t number = 0; number < redirect_taints.size(); ++number)
        EXPECT(item_with("response_redirect_taint"sv, number).response.redirect_taint == redirect_taints[number]);
}
