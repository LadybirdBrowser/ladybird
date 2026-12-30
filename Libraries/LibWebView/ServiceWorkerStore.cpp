/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/JsonArray.h>
#include <AK/JsonValue.h>
#include <LibURL/Parser.h>
#include <LibWebView/ServiceWorkerStore.h>
#include <LibWebView/ServiceWorkerStoredValues.h>

namespace WebView {

using namespace Web::ServiceWorker;
using namespace ServiceWorkerStoredValues;

static constexpr u32 SERVICE_WORKER_SCHEMA_BASELINE_VERSION = 1u;

// An origin or a site that a row has none of is stored as the empty string, which neither serializes to. The id of a
// cache and of an item is the one that the cache storage gave it, and the items of a request response list are in the
// order of their ids.
ErrorOr<Database::MigrationOutcome> ServiceWorkerStore::migrate_schema(Database::Database& database, Database::MigrationMode mode)
{
    auto migrations = to_array<Database::Migration>({
        {
            .version = SERVICE_WORKER_SCHEMA_BASELINE_VERSION,
            .sql = R"#(
                CREATE TABLE IF NOT EXISTS ServiceWorkerRegistrations (
                    id INTEGER PRIMARY KEY,
                    storage_key TEXT NOT NULL,
                    top_level_site TEXT NOT NULL,
                    has_cross_site_ancestor BOOLEAN NOT NULL,
                    scope_url TEXT NOT NULL,
                    update_via_cache INTEGER NOT NULL,
                    last_write INTEGER NOT NULL,
                    navigation_preload_enabled BOOLEAN NOT NULL,
                    navigation_preload_header_value BLOB NOT NULL,
                    last_update_check_time INTEGER
                );
                CREATE TABLE IF NOT EXISTS ServiceWorkers (
                    id INTEGER PRIMARY KEY,
                    registration_id INTEGER NOT NULL,
                    is_active BOOLEAN NOT NULL,
                    script_url TEXT NOT NULL,
                    type INTEGER NOT NULL,
                    state INTEGER NOT NULL,
                    event_types_to_handle TEXT NOT NULL,
                    top_level_origin TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS ServiceWorkersByRegistration ON ServiceWorkers (registration_id);
                CREATE TABLE IF NOT EXISTS ServiceWorkerScriptResources (
                    worker_id INTEGER NOT NULL,
                    position INTEGER NOT NULL,
                    url TEXT NOT NULL,
                    status INTEGER NOT NULL,
                    header_list BLOB NOT NULL,
                    body_file INTEGER NOT NULL,
                    body_size INTEGER NOT NULL,
                    response_url TEXT NOT NULL,
                    is_cors_cross_origin BOOLEAN NOT NULL,
                    PRIMARY KEY(worker_id, position)
                );
                CREATE TABLE IF NOT EXISTS ServiceWorkerCaches (
                    id INTEGER PRIMARY KEY,
                    storage_key TEXT NOT NULL,
                    top_level_site TEXT NOT NULL,
                    has_cross_site_ancestor BOOLEAN NOT NULL,
                    name BLOB NOT NULL,
                    last_write INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS ServiceWorkerCacheItems (
                    id INTEGER PRIMARY KEY,
                    cache_id INTEGER NOT NULL,
                    request_method BLOB NOT NULL,
                    request_url_list TEXT NOT NULL,
                    request_redirect_chain TEXT NOT NULL,
                    request_origin TEXT NOT NULL,
                    request_header_list BLOB NOT NULL,
                    request_destination INTEGER NOT NULL,
                    request_mode INTEGER NOT NULL,
                    request_credentials_mode INTEGER NOT NULL,
                    request_cache_mode INTEGER NOT NULL,
                    request_redirect_mode INTEGER NOT NULL,
                    request_referrer TEXT NOT NULL,
                    request_referrer_policy INTEGER NOT NULL,
                    request_integrity_metadata TEXT NOT NULL,
                    request_keepalive BOOLEAN NOT NULL,
                    request_reload_navigation BOOLEAN NOT NULL,
                    request_history_navigation BOOLEAN NOT NULL,
                    response_type INTEGER NOT NULL,
                    response_status INTEGER NOT NULL,
                    response_status_message BLOB NOT NULL,
                    response_header_list BLOB NOT NULL,
                    response_url_list TEXT NOT NULL,
                    response_cors_exposed_header_name_list BLOB NOT NULL,
                    response_range_requested BOOLEAN NOT NULL,
                    response_request_includes_credentials BOOLEAN NOT NULL,
                    response_timing_allow_passed BOOLEAN NOT NULL,
                    response_redirect_taint INTEGER NOT NULL,
                    response_padding INTEGER NOT NULL,
                    response_body_size INTEGER,
                    charged_size INTEGER NOT NULL
                );
                CREATE INDEX IF NOT EXISTS ServiceWorkerCacheItemsByCache ON ServiceWorkerCacheItems (cache_id);
            )#"sv,
        },
    });

    if (TRY(database.migrate("ServiceWorkers"sv, migrations, mode)) != Database::MigrationOutcome::Success)
        return Database::MigrationOutcome::DatabaseTooNew;
    if (TRY(PendingFileRemovals::migrate_schema(database, mode)) != Database::MigrationOutcome::Success)
        return Database::MigrationOutcome::DatabaseTooNew;

    // Removing a name leaves the request response list available to existing Cache objects.
    // Record its owner when the name is deleted, even by an older build. It may have
    // reused the ID of an unnamed cache whose items it removed on startup.
    auto unnamed_cache_migrations = to_array<Database::Migration>({
        {
            .version = 1,
            .sql = R"#(
                CREATE TABLE ServiceWorkerUnnamedCaches (
                    id INTEGER PRIMARY KEY,
                    storage_key TEXT NOT NULL,
                    last_write INTEGER NOT NULL
                );
                CREATE TRIGGER RememberUnnamedCache AFTER DELETE ON ServiceWorkerCaches
                BEGIN
                    INSERT OR REPLACE INTO ServiceWorkerUnnamedCaches (id, storage_key, last_write)
                    VALUES (OLD.id, OLD.storage_key, OLD.last_write);
                END;
            )#"sv,
        },
    });
    return database.migrate("ServiceWorkerUnnamedCaches"sv, unnamed_cache_migrations, mode);
}

ErrorOr<NonnullOwnPtr<ServiceWorkerStore>> ServiceWorkerStore::create(Database::Database& database, Optional<ByteString> directory)
{
    auto script_files = directory.has_value()
        ? TRY(ServiceWorkerStoredFiles::create(ByteString::formatted("{}/Scripts", *directory)))
        : ServiceWorkerStoredFiles::create_in_memory();

    Statements statements {};
    statements.pending_file_removals = TRY(PendingFileRemovals::prepare(database, PendingFileRemovals::Store::ServiceWorkerScripts, "SELECT body_file FROM ServiceWorkerScriptResources"sv));

    statements.select_storage_keys_in_range = TRY(database.prepare_statement("SELECT storage_key FROM ServiceWorkerRegistrations WHERE storage_key >= ?1 AND storage_key < ?2 UNION SELECT storage_key FROM ServiceWorkerCaches WHERE storage_key >= ?1 AND storage_key < ?2;"sv));
    statements.select_registrations = TRY(database.prepare_statement("SELECT id, storage_key, top_level_site, has_cross_site_ancestor, scope_url, update_via_cache, last_write, navigation_preload_enabled, navigation_preload_header_value, last_update_check_time IS NOT NULL, COALESCE(last_update_check_time, 0) FROM ServiceWorkerRegistrations ORDER BY id;"sv));
    statements.select_workers = TRY(database.prepare_statement("SELECT id, registration_id, is_active, script_url, type, state, event_types_to_handle, top_level_origin FROM ServiceWorkers ORDER BY id;"sv));
    statements.select_greatest_registration_id = TRY(database.prepare_statement("SELECT COALESCE(MAX(id), 0) FROM ServiceWorkerRegistrations;"sv));
    statements.select_greatest_worker_id = TRY(database.prepare_statement("SELECT MAX(COALESCE((SELECT MAX(id) FROM ServiceWorkers), 0), COALESCE((SELECT MAX(worker_id) FROM ServiceWorkerScriptResources), 0));"sv));
    statements.select_script_resources = TRY(database.prepare_statement("SELECT url, status, header_list, body_file, body_size, response_url, is_cors_cross_origin FROM ServiceWorkerScriptResources WHERE worker_id = ? ORDER BY position;"sv));
    statements.select_size_of_script_resources = TRY(database.prepare_statement("SELECT COALESCE(SUM(OCTET_LENGTH(url) + body_size), 0) FROM ServiceWorkerScriptResources WHERE worker_id = ?;"sv));
    statements.select_script_files = TRY(database.prepare_statement("SELECT body_file FROM ServiceWorkerScriptResources;"sv));
    statements.select_script_files_of_worker = TRY(database.prepare_statement("SELECT body_file FROM ServiceWorkerScriptResources WHERE worker_id = ?;"sv));
    statements.select_script_files_of_other_workers = TRY(database.prepare_statement("SELECT body_file FROM ServiceWorkerScriptResources WHERE worker_id IN (SELECT id FROM ServiceWorkers WHERE registration_id = ? AND id NOT IN (?, ?));"sv));
    statements.select_script_files_of_registration = TRY(database.prepare_statement("SELECT body_file FROM ServiceWorkerScriptResources WHERE worker_id IN (SELECT id FROM ServiceWorkers WHERE registration_id = ?);"sv));
    statements.put_registration = TRY(database.prepare_statement("INSERT OR REPLACE INTO ServiceWorkerRegistrations (id, storage_key, top_level_site, has_cross_site_ancestor, scope_url, update_via_cache, last_write, navigation_preload_enabled, navigation_preload_header_value, last_update_check_time) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?);"sv));
    statements.put_worker = TRY(database.prepare_statement("INSERT OR REPLACE INTO ServiceWorkers (id, registration_id, is_active, script_url, type, state, event_types_to_handle, top_level_origin) VALUES (?, ?, ?, ?, ?, ?, ?, ?);"sv));
    statements.put_script_resource = TRY(database.prepare_statement("INSERT OR REPLACE INTO ServiceWorkerScriptResources (worker_id, position, url, status, header_list, body_file, body_size, response_url, is_cors_cross_origin) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?);"sv));
    statements.delete_script_resources_of_worker = TRY(database.prepare_statement("DELETE FROM ServiceWorkerScriptResources WHERE worker_id = ?;"sv));
    statements.delete_script_resources_of_other_workers = TRY(database.prepare_statement("DELETE FROM ServiceWorkerScriptResources WHERE worker_id IN (SELECT id FROM ServiceWorkers WHERE registration_id = ? AND id NOT IN (?, ?));"sv));
    statements.delete_other_workers = TRY(database.prepare_statement("DELETE FROM ServiceWorkers WHERE registration_id = ? AND id NOT IN (?, ?);"sv));
    statements.delete_script_resources_of_registration = TRY(database.prepare_statement("DELETE FROM ServiceWorkerScriptResources WHERE worker_id IN (SELECT id FROM ServiceWorkers WHERE registration_id = ?);"sv));
    statements.delete_workers_of_registration = TRY(database.prepare_statement("DELETE FROM ServiceWorkers WHERE registration_id = ?;"sv));
    statements.delete_registration = TRY(database.prepare_statement("DELETE FROM ServiceWorkerRegistrations WHERE id = ?;"sv));
    statements.estimate_size_written_since = TRY(database.prepare_statement(R"#(
        SELECT
            (SELECT COALESCE(SUM(OCTET_LENGTH(storage_key) + OCTET_LENGTH(top_level_site) + OCTET_LENGTH(scope_url) + OCTET_LENGTH(navigation_preload_header_value)), 0) FROM ServiceWorkerRegistrations WHERE last_write >= ?)
          + (SELECT COALESCE(SUM(OCTET_LENGTH(script_url) + OCTET_LENGTH(event_types_to_handle) + OCTET_LENGTH(top_level_origin)), 0) FROM ServiceWorkers WHERE registration_id IN (SELECT id FROM ServiceWorkerRegistrations WHERE last_write >= ?))
          + (SELECT COALESCE(SUM(OCTET_LENGTH(url) + OCTET_LENGTH(header_list) + body_size), 0) FROM ServiceWorkerScriptResources WHERE worker_id IN (SELECT id FROM ServiceWorkers WHERE registration_id IN (SELECT id FROM ServiceWorkerRegistrations WHERE last_write >= ?)));
    )#"sv));

    auto store = adopt_own(*new ServiceWorkerStore { database, statements, move(script_files) });
    TRY(store->remove_script_files_that_no_row_names());
    if (auto result = store->remove_pending_files(UnixDateTime::earliest()); result.is_error())
        warnln("Unable to remove the scripts of cleared service workers: {}", result.error());
    return store;
}

ServiceWorkerStore::ServiceWorkerStore(NonnullRefPtr<Database::Database> database, Statements statements, NonnullOwnPtr<ServiceWorkerStoredFiles> script_files)
    : m_database(move(database))
    , m_statements(statements)
    , m_script_files(move(script_files))
{
}

ErrorOr<void> ServiceWorkerStore::remove_script_files_that_no_row_names()
{
    HashTable<ServiceWorkerStoredFiles::FileId> named_files;
    TRY(m_database->try_execute_statement(m_statements.select_script_files, [&](auto statement_id) -> ErrorOr<void> {
        auto file = m_database->result_column<i64>(statement_id, 0);
        if (file > 0) {
            named_files.set(static_cast<u64>(file));
            m_greatest_script_file_id = max(m_greatest_script_file_id, static_cast<u64>(file));
        }
        return {};
    }));

    // A file that is removed here may have had the greatest number.
    m_greatest_script_file_id = max(m_greatest_script_file_id, m_script_files->remove_all_but(named_files));
    return {};
}

// The numbers that the rows hold for the values of an enumeration are the store's own, so that they stay what they are
// when an enumeration changes.
static i64 stored_update_via_cache(ServiceWorkerUpdateViaCache update_via_cache)
{
    switch (update_via_cache) {
    case ServiceWorkerUpdateViaCache::Imports:
        return 0;
    case ServiceWorkerUpdateViaCache::All:
        return 1;
    case ServiceWorkerUpdateViaCache::None:
        return 2;
    }
    VERIFY_NOT_REACHED();
}

static Optional<ServiceWorkerUpdateViaCache> update_via_cache_from_stored(i64 value)
{
    switch (value) {
    case 0:
        return ServiceWorkerUpdateViaCache::Imports;
    case 1:
        return ServiceWorkerUpdateViaCache::All;
    case 2:
        return ServiceWorkerUpdateViaCache::None;
    default:
        return {};
    }
}

static i64 stored_worker_type(Web::HTML::WorkerType type)
{
    switch (type) {
    case Web::HTML::WorkerType::Classic:
        return 0;
    case Web::HTML::WorkerType::Module:
        return 1;
    }
    VERIFY_NOT_REACHED();
}

static Optional<Web::HTML::WorkerType> worker_type_from_stored(i64 value)
{
    switch (value) {
    case 0:
        return Web::HTML::WorkerType::Classic;
    case 1:
        return Web::HTML::WorkerType::Module;
    default:
        return {};
    }
}

static i64 stored_worker_state(ServiceWorkerState state)
{
    switch (state) {
    case ServiceWorkerState::Installed:
        return 0;
    case ServiceWorkerState::Activating:
        return 1;
    case ServiceWorkerState::Activated:
        return 2;
    case ServiceWorkerState::Parsed:
    case ServiceWorkerState::Installing:
    case ServiceWorkerState::Redundant:
        break;
    }
    VERIFY_NOT_REACHED();
}

static Optional<ServiceWorkerState> worker_state_from_stored(i64 value)
{
    switch (value) {
    case 0:
        return ServiceWorkerState::Installed;
    case 1:
        return ServiceWorkerState::Activating;
    case 2:
        return ServiceWorkerState::Activated;
    default:
        return {};
    }
}

static String stored_event_types(Vector<String> const& event_types)
{
    JsonArray array;
    for (auto const& event_type : event_types)
        array.must_append(JsonValue { event_type });
    return array.serialized();
}

static Optional<Vector<String>> event_types_from_stored(StringView stored)
{
    auto value = JsonValue::from_string(stored);
    if (value.is_error() || !value.value().is_array())
        return {};
    Vector<String> event_types;
    for (auto const& event_type : value.value().as_array().values()) {
        if (!event_type.is_string())
            return {};
        event_types.append(event_type.as_string());
    }
    return event_types;
}

ErrorOr<ServiceWorkerStore::StoredRegistrations> ServiceWorkerStore::load_registrations()
{
    struct RegistrationRow {
        i64 id { 0 };
        String storage_key;
        Utf16String top_level_site;
        bool has_cross_site_ancestor { false };
        String scope_url;
        i64 update_via_cache { 0 };
        UnixDateTime last_write;
        bool navigation_preload_enabled { false };
        ByteString navigation_preload_header_value;
        Optional<UnixDateTime> last_update_check_time;
    };
    struct WorkerRow {
        i64 id { 0 };
        i64 registration_id { 0 };
        bool is_active { false };
        String script_url;
        i64 type { 0 };
        i64 state { 0 };
        String event_types_to_handle;
        String top_level_origin;
    };
    Vector<RegistrationRow> registration_rows;
    Vector<WorkerRow> worker_rows;
    i64 greatest_registration_id = 0;
    i64 greatest_worker_id = 0;

    TRY(m_database->read_transaction([&]() -> ErrorOr<void> {
        TRY(m_database->try_execute_statement(m_statements.select_registrations, [&](auto statement_id) -> ErrorOr<void> {
            registration_rows.append({
                .id = m_database->result_column<i64>(statement_id, 0),
                .storage_key = m_database->result_column<String>(statement_id, 1),
                .top_level_site = m_database->result_column<Utf16String>(statement_id, 2),
                .has_cross_site_ancestor = m_database->result_column<bool>(statement_id, 3),
                .scope_url = m_database->result_column<String>(statement_id, 4),
                .update_via_cache = m_database->result_column<i64>(statement_id, 5),
                .last_write = m_database->result_column<UnixDateTime>(statement_id, 6),
                .navigation_preload_enabled = m_database->result_column<bool>(statement_id, 7),
                .navigation_preload_header_value = m_database->result_column<ByteString>(statement_id, 8),
                .last_update_check_time = m_database->result_column<bool>(statement_id, 9) ? Optional<UnixDateTime> { m_database->result_column<UnixDateTime>(statement_id, 10) } : Optional<UnixDateTime> {},
            });
            return {};
        }));
        TRY(m_database->try_execute_statement(m_statements.select_workers, [&](auto statement_id) -> ErrorOr<void> {
            worker_rows.append({
                .id = m_database->result_column<i64>(statement_id, 0),
                .registration_id = m_database->result_column<i64>(statement_id, 1),
                .is_active = m_database->result_column<bool>(statement_id, 2),
                .script_url = m_database->result_column<String>(statement_id, 3),
                .type = m_database->result_column<i64>(statement_id, 4),
                .state = m_database->result_column<i64>(statement_id, 5),
                .event_types_to_handle = m_database->result_column<String>(statement_id, 6),
                .top_level_origin = m_database->result_column<String>(statement_id, 7),
            });
            return {};
        }));
        TRY(m_database->try_execute_statement(m_statements.select_greatest_registration_id, [&](auto statement_id) -> ErrorOr<void> {
            greatest_registration_id = m_database->result_column<i64>(statement_id, 0);
            return {};
        }));
        TRY(m_database->try_execute_statement(m_statements.select_greatest_worker_id, [&](auto statement_id) -> ErrorOr<void> {
            greatest_worker_id = m_database->result_column<i64>(statement_id, 0);
            return {};
        }));
        return {};
    }));

    auto worker_from_row = [](WorkerRow const& row) -> Optional<Worker> {
        auto script_url = URL::Parser::basic_parse(row.script_url);
        auto type = worker_type_from_stored(row.type);
        auto state = worker_state_from_stored(row.state);
        auto event_types = event_types_from_stored(row.event_types_to_handle);
        Optional<URL::Origin> top_level_origin;
        if (!row.top_level_origin.is_empty()) {
            top_level_origin = origin_from_stored(row.top_level_origin);
            if (!top_level_origin.has_value())
                return {};
        }
        if (row.id <= 0 || !script_url.has_value() || !type.has_value() || !state.has_value() || !event_types.has_value())
            return {};

        // The state of a worker goes with the registration's slot that it is in.
        if (row.is_active == (*state == ServiceWorkerState::Installed))
            return {};
        return Worker {
            .id = static_cast<ServiceWorkerId>(row.id),
            .script_url = script_url.release_value(),
            .type = *type,
            .state = *state,
            .set_of_event_types_to_handle = event_types.release_value(),
            .top_level_origin = move(top_level_origin),
        };
    };

    StoredRegistrations stored;
    stored.greatest_registration_id = static_cast<ServiceWorkerRegistrationId>(max<i64>(greatest_registration_id, 0));
    stored.greatest_service_worker_id = static_cast<ServiceWorkerId>(max<i64>(greatest_worker_id, 0));
    for (auto const& row : registration_rows) {
        auto storage_key_origin = origin_from_stored(row.storage_key);
        auto scope_url = URL::Parser::basic_parse(row.scope_url);
        auto update_via_cache = update_via_cache_from_stored(row.update_via_cache);
        if (row.id <= 0 || !storage_key_origin.has_value() || !scope_url.has_value() || !update_via_cache.has_value()) {
            warnln("Leaving out a stored service worker registration that cannot be read, for the scope {}", row.scope_url);
            continue;
        }

        Registration registration {
            .id = static_cast<ServiceWorkerRegistrationId>(row.id),
            .storage_key_origin = storage_key_origin.release_value(),
            .top_level_site = row.top_level_site.is_empty() ? Optional<Utf16String> {} : Optional<Utf16String> { row.top_level_site },
            .has_cross_site_ancestor = row.has_cross_site_ancestor,
            .scope_url = scope_url.release_value(),
            .update_via_cache = *update_via_cache,
            .navigation_preload_enabled = row.navigation_preload_enabled,
            .navigation_preload_header_value = row.navigation_preload_header_value,
            .last_update_check_time = row.last_update_check_time,
            .last_write = row.last_write,
            .waiting_worker = {},
            .active_worker = {},
        };

        bool can_be_read = true;
        for (auto const& worker_row : worker_rows) {
            if (worker_row.registration_id != row.id)
                continue;
            auto worker = worker_from_row(worker_row);
            auto& slot = worker_row.is_active ? registration.active_worker : registration.waiting_worker;
            if (!worker.has_value() || slot.has_value()) {
                can_be_read = false;
                break;
            }
            slot = worker.release_value();
        }
        if (!can_be_read || (!registration.waiting_worker.has_value() && !registration.active_worker.has_value())) {
            warnln("Leaving out a stored service worker registration whose workers cannot be read, for the scope {}", row.scope_url);
            continue;
        }
        stored.registrations.append(move(registration));
    }
    return stored;
}

ErrorOr<Vector<ServiceWorkerScriptResource>> ServiceWorkerStore::load_script_resources(ServiceWorkerId worker_id)
{
    Vector<ServiceWorkerScriptResource> script_resources;
    TRY(m_database->try_execute_statement(
        m_statements.select_script_resources,
        [&](auto statement_id) -> ErrorOr<void> {
            auto url = URL::Parser::basic_parse(m_database->result_column<String>(statement_id, 0));
            auto status = m_database->result_column<i64>(statement_id, 1);
            if (!url.has_value() || status < 0 || status > NumericLimits<u16>::max())
                return Error::from_string_literal("A stored script of a service worker cannot be read");
            auto stored_header_list = m_database->result_column<ByteBuffer>(statement_id, 2);
            auto header_list = TRY(header_list_from_stored(stored_header_list.bytes()));
            auto body_file = m_database->result_column<i64>(statement_id, 3);
            auto body_size = m_database->result_column<i64>(statement_id, 4);
            if (body_file <= 0)
                return Error::from_string_literal("A stored script of a service worker cannot be read");
            auto body = TRY(m_script_files->read(static_cast<u64>(body_file)));
            if (body_size < 0 || body.size() != static_cast<u64>(body_size))
                return Error::from_string_literal("A stored script of a service worker is cut short");
            Optional<URL::URL> response_url;
            if (auto stored_response_url = m_database->result_column<String>(statement_id, 5); !stored_response_url.is_empty()) {
                response_url = URL::Parser::basic_parse(stored_response_url);
                if (!response_url.has_value())
                    return Error::from_string_literal("A stored script of a service worker cannot be read");
            }
            script_resources.append({
                .url = url.release_value(),
                .response_url = move(response_url),
                .status = static_cast<u16>(status),
                .header_list = move(header_list),
                .body = move(body),
                .is_cors_cross_origin = m_database->result_column<bool>(statement_id, 6),
            });
            return {};
        },
        row_id(worker_id)));
    return script_resources;
}

ErrorOr<u64> ServiceWorkerStore::size_of_script_resources(ServiceWorkerId worker_id)
{
    u64 size = 0;
    TRY(m_database->try_execute_statement(
        m_statements.select_size_of_script_resources,
        [&](auto statement_id) -> ErrorOr<void> {
            size = static_cast<u64>(max<i64>(m_database->result_column<i64>(statement_id, 0), 0));
            return {};
        },
        row_id(worker_id)));
    return size;
}

ErrorOr<void> ServiceWorkerStore::put_registration(Registration const& registration, ReadonlySpan<NewScriptResources> new_script_resources)
{
    VERIFY(registration.waiting_worker.has_value() || registration.active_worker.has_value());

    // No worker has the id 0, which stands for a slot that is empty here.
    auto waiting_worker_id = row_id(registration.waiting_worker.map([](auto const& worker) { return worker.id; }).value_or(0));
    auto active_worker_id = row_id(registration.active_worker.map([](auto const& worker) { return worker.id; }).value_or(0));

    Vector<ServiceWorkerStoredFiles::FileId> written_files;
    Vector<i64> files_to_remove;
    auto storage_key = registration.storage_key_origin.serialize();
    auto collect_file_to_remove = [&] {
        return [&](Database::StatementID statement_id) -> ErrorOr<void> {
            auto id = m_database->result_column<i64>(statement_id, 0);
            return m_statements.pending_file_removals.add(*m_database, id, storage_key, registration.last_write, &files_to_remove);
        };
    };

    auto write_files_and_rows = [&]() -> ErrorOr<void> {
        for (auto const& script_resources_of_worker : new_script_resources) {
            for (auto const& script_resource : script_resources_of_worker.script_resources) {
                auto file = ++m_greatest_script_file_id;
                written_files.append(file);
                TRY(m_script_files->write(file, script_resource.body.bytes()));
            }
        }

        return m_database->transaction([&]() -> ErrorOr<void> {
            auto registration_id = row_id(registration.id);
            TRY(m_database->try_execute_statement(
                m_statements.put_registration,
                {},
                registration_id,
                storage_key,
                registration.top_level_site.value_or({}),
                registration.has_cross_site_ancestor,
                registration.scope_url.serialize(),
                stored_update_via_cache(registration.update_via_cache),
                registration.last_write,
                registration.navigation_preload_enabled,
                registration.navigation_preload_header_value,
                registration.last_update_check_time));

            TRY(m_database->try_execute_statement(m_statements.select_script_files_of_other_workers, collect_file_to_remove(), registration_id, waiting_worker_id, active_worker_id));
            TRY(m_database->try_execute_statement(m_statements.delete_script_resources_of_other_workers, {}, registration_id, waiting_worker_id, active_worker_id));
            TRY(m_database->try_execute_statement(m_statements.delete_other_workers, {}, registration_id, waiting_worker_id, active_worker_id));

            auto put_worker = [&](Optional<Worker> const& worker, bool is_active) -> ErrorOr<void> {
                if (!worker.has_value())
                    return {};
                return m_database->try_execute_statement(
                    m_statements.put_worker,
                    {},
                    row_id(worker->id),
                    registration_id,
                    is_active,
                    worker->script_url.serialize(),
                    stored_worker_type(worker->type),
                    stored_worker_state(worker->state),
                    stored_event_types(worker->set_of_event_types_to_handle),
                    stored_origin(worker->top_level_origin));
            };
            TRY(put_worker(registration.waiting_worker, false));
            TRY(put_worker(registration.active_worker, true));

            size_t written_file_index = 0;
            for (auto const& script_resources_of_worker : new_script_resources) {
                auto worker_id = row_id(script_resources_of_worker.worker_id);
                VERIFY(worker_id == waiting_worker_id || worker_id == active_worker_id);
                TRY(m_database->try_execute_statement(m_statements.select_script_files_of_worker, collect_file_to_remove(), worker_id));
                TRY(m_database->try_execute_statement(m_statements.delete_script_resources_of_worker, {}, worker_id));
                i64 position = 0;
                for (auto const& script_resource : script_resources_of_worker.script_resources) {
                    auto header_list = TRY(stored_header_list(script_resource.header_list));
                    TRY(m_database->try_execute_statement(
                        m_statements.put_script_resource,
                        {},
                        worker_id,
                        position++,
                        script_resource.url.serialize(),
                        static_cast<u32>(script_resource.status),
                        header_list.bytes(),
                        row_id(written_files[written_file_index++]),
                        static_cast<i64>(script_resource.body.size()),
                        script_resource.response_url.has_value() ? script_resource.response_url->serialize() : String {},
                        script_resource.is_cors_cross_origin));
                }
            }
            return {};
        });
    };

    if (auto result = write_files_and_rows(); result.is_error()) {
        for (auto file : written_files)
            m_script_files->remove(file);
        return result;
    }

    m_script_files->remove_files_after_commit(*m_database, m_statements.pending_file_removals, move(files_to_remove));
    return {};
}

ErrorOr<void> ServiceWorkerStore::delete_registrations(ReadonlySpan<RegistrationToRemove> registrations)
{
    return m_database->transaction([&]() -> ErrorOr<void> {
        for (auto const& registration : registrations) {
            TRY(m_database->try_execute_statement(
                m_statements.select_script_files_of_registration,
                [&](auto statement_id) -> ErrorOr<void> {
                    auto id = m_database->result_column<i64>(statement_id, 0);
                    return m_statements.pending_file_removals.add(*m_database, id, registration.storage_key, registration.last_write);
                },
                row_id(registration.id)));
            TRY(m_database->try_execute_statement(m_statements.delete_script_resources_of_registration, {}, row_id(registration.id)));
            TRY(m_database->try_execute_statement(m_statements.delete_workers_of_registration, {}, row_id(registration.id)));
            TRY(m_database->try_execute_statement(m_statements.delete_registration, {}, row_id(registration.id)));
        }
        return {};
    });
}

ErrorOr<void> ServiceWorkerStore::remove_pending_files(UnixDateTime since, Function<bool(URL::Origin const&)> const& matches)
{
    return m_script_files->remove_pending_files(*m_database, m_statements.pending_file_removals, since, matches);
}

Requests::CacheSizes ServiceWorkerStore::estimate_size_written_since(UnixDateTime since) const
{
    auto estimate = [&](i64 since_milliseconds) -> u64 {
        u64 size = 0;
        auto result = m_database->try_execute_statement(
            m_statements.estimate_size_written_since,
            [&](auto statement_id) -> ErrorOr<void> {
                size = static_cast<u64>(max<i64>(m_database->result_column<i64>(statement_id, 0), 0));
                return {};
            },
            since_milliseconds, since_milliseconds, since_milliseconds);
        if (result.is_error())
            warnln("Unable to estimate the size of service worker registrations: {}", result.error());
        return size;
    };
    Requests::CacheSizes sizes;
    sizes.since_requested_time = estimate(since.milliseconds_since_epoch());
    sizes.total = estimate(0);
    return sizes;
}

Vector<String> ServiceWorkerStore::storage_keys_in_range(String const& first, String const& end) const
{
    Vector<String> storage_keys;
    auto result = m_database->try_execute_statement(
        m_statements.select_storage_keys_in_range,
        [&](auto statement_id) -> ErrorOr<void> {
            storage_keys.append(m_database->result_column<String>(statement_id, 0));
            return {};
        },
        first, end);
    if (result.is_error())
        warnln("Unable to list the storage keys of service worker registrations and caches: {}", result.error());
    return storage_keys;
}

}
