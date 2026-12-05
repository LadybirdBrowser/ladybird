/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/DirIterator.h>
#include <LibCore/File.h>
#include <LibDatabase/Database.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/ServiceWorkerStore.h>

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
