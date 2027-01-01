/*
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/StdLibExtras.h>
#include <LibDatabase/Database.h>
#include <LibWebView/StorageAreaRegistry.h>
#include <LibWebView/StorageJar.h>

using Web::StorageAPI::quota_for;
using Web::StorageAPI::storage_quota_size;

namespace WebView {

static constexpr u32 WEB_STORAGE_SCHEMA_BASELINE_VERSION = 2u;

static u64 item_quota_size(Utf16String const& key, Utf16String const& value)
{
    return storage_quota_size(key) + storage_quota_size(value);
}

ErrorOr<Database::MigrationOutcome> StorageJar::migrate_schema(Database::Database& database, Database::MigrationMode mode)
{
    auto migrations = to_array<Database::Migration>({
        {
            .version = WEB_STORAGE_SCHEMA_BASELINE_VERSION,
            .sql = R"#(
                CREATE TABLE IF NOT EXISTS WebStorage (
                    storage_endpoint INTEGER,
                    storage_key TEXT,
                    bottle_key TEXT,
                    bottle_value TEXT,
                    last_access_time INTEGER,
                    PRIMARY KEY(storage_endpoint, storage_key, bottle_key)
                );
            )#"sv,
        },
    });

    return database.migrate("WebStorage"sv, migrations, mode);
}

ErrorOr<NonnullOwnPtr<StorageJar>> StorageJar::create(Database::Database& database)
{
    Statements statements {};

    statements.get_item = TRY(database.prepare_statement("SELECT bottle_value FROM WebStorage WHERE storage_endpoint = ? AND storage_key = ? AND bottle_key = ?;"sv));
    statements.set_item = TRY(database.prepare_statement(R"#(
        INSERT INTO WebStorage (storage_endpoint, storage_key, bottle_key, bottle_value, last_access_time)
        VALUES (?, ?, ?, ?, ?)
        ON CONFLICT(storage_endpoint, storage_key, bottle_key) DO UPDATE SET
            bottle_value = excluded.bottle_value,
            last_access_time = MAX(COALESCE(last_access_time, excluded.last_access_time), excluded.last_access_time);
    )#"sv));
    statements.delete_item = TRY(database.prepare_statement("DELETE FROM WebStorage WHERE storage_endpoint = ? AND storage_key = ? AND bottle_key = ?;"sv));
    statements.delete_items_accessed_since = TRY(database.prepare_statement("DELETE FROM WebStorage WHERE last_access_time >= ?;"sv));
    statements.bottles_accessed_since = TRY(database.prepare_statement("SELECT DISTINCT storage_endpoint, storage_key FROM WebStorage WHERE last_access_time >= ?;"sv));
    statements.mark_accessed = TRY(database.prepare_statement(R"#(
        UPDATE WebStorage SET last_access_time = ?1
        WHERE storage_endpoint = ?2 AND storage_key = ?3 AND (last_access_time IS NULL OR last_access_time < ?1);
    )#"sv));
    statements.clear = TRY(database.prepare_statement("DELETE FROM WebStorage WHERE storage_endpoint = ? AND storage_key = ?;"sv));
    statements.get_keys = TRY(database.prepare_statement("SELECT bottle_key FROM WebStorage WHERE storage_endpoint = ? AND storage_key = ? ORDER BY rowid;"sv));
    statements.get_items = TRY(database.prepare_statement("SELECT bottle_key, bottle_value FROM WebStorage WHERE storage_endpoint = ? AND storage_key = ? ORDER BY rowid;"sv));
    statements.calculate_size = TRY(database.prepare_statement("SELECT COALESCE(SUM(COALESCE(OCTET_LENGTH(bottle_key), 0) + COALESCE(OCTET_LENGTH(bottle_value), 0)), 0) FROM WebStorage WHERE storage_key = ?;"sv));
    statements.calculate_bottle_size = TRY(database.prepare_statement("SELECT COALESCE(SUM(COALESCE(OCTET_LENGTH(bottle_key), 0) + COALESCE(OCTET_LENGTH(bottle_value), 0)), 0) FROM WebStorage WHERE storage_endpoint = ? AND storage_key = ?;"sv));
    statements.data_version = TRY(database.prepare_statement("PRAGMA data_version;"sv));
    statements.estimate_storage_size_accessed_since = TRY(database.prepare_statement("SELECT COALESCE(SUM(COALESCE(OCTET_LENGTH(storage_key), 0) + COALESCE(OCTET_LENGTH(bottle_key), 0) + COALESCE(OCTET_LENGTH(bottle_value), 0)), 0) FROM WebStorage WHERE last_access_time >= ?;"sv));

    statements.storage_keys_for_endpoint = TRY(database.prepare_statement("SELECT DISTINCT storage_key FROM WebStorage WHERE storage_endpoint = ?;"sv));
    statements.storage_keys_in_range = TRY(database.prepare_statement("SELECT DISTINCT storage_key FROM WebStorage WHERE storage_endpoint = ? AND storage_key >= ? AND storage_key < ?;"sv));

    return adopt_own(*new StorageJar { PersistedStorage { database, statements } });
}

NonnullOwnPtr<StorageJar> StorageJar::create()
{
    return adopt_own(*new StorageJar { OptionalNone {} });
}

StorageJar::StorageJar(Optional<PersistedStorage> persisted_storage)
    : m_persisted_storage(move(persisted_storage))
{
}

StorageJar::~StorageJar()
{
    StorageAreaRegistry::the().remove_areas_of({}, *this);
}

void StorageJar::notify(StorageChange const& change)
{
    // The registry hears of every change to every jar, by construction: nothing installed and nothing to forget.
    StorageAreaRegistry::the().did_change({}, *this, change);
    if (on_change)
        on_change(change);
}

Optional<Utf16String> StorageJar::get_item(StorageEndpointType storage_endpoint, String const& storage_key, Utf16String const& bottle_key)
{
    StorageLocation storage_location { storage_endpoint, storage_key, bottle_key };

    if (!m_persisted_storage.has_value())
        return m_transient_storage.get_item(storage_location);
    auto item = m_persisted_storage->get_item(storage_location);
    if (item.is_error()) {
        m_persisted_storage->warn_of_failure("read"sv, item.error());
        return {};
    }
    return item.release_value();
}

ErrorOr<Vector<StorageItem>> StorageJar::get_all_items(StorageEndpointType storage_endpoint, String const& storage_key)
{
    if (!m_persisted_storage.has_value())
        return m_transient_storage.get_items(storage_endpoint, storage_key);
    auto items = m_persisted_storage->get_items(storage_endpoint, storage_key);
    if (items.is_error())
        m_persisted_storage->warn_of_failure("read"sv, items.error());
    return items;
}

StorageSetResult StorageJar::set_item(StorageEndpointType storage_endpoint, String const& storage_key, Utf16String const& bottle_key, Utf16String const& bottle_value)
{
    StorageLocation storage_location { storage_endpoint, storage_key, bottle_key };

    auto result = m_persisted_storage.has_value()
        ? m_persisted_storage->set_item(storage_location, bottle_value)
        : m_transient_storage.set_item(storage_location, bottle_value);

    // A refused write and a write of the value already there change nothing, so neither is reported.
    if (auto const* old_value = result.get_pointer<Optional<Utf16String>>(); old_value && *old_value != bottle_value)
        notify({ StorageChange::Type::Set, storage_endpoint, storage_key, bottle_key, *old_value, bottle_value });
    return result;
}

bool StorageJar::remove_item(StorageEndpointType storage_endpoint, String const& storage_key, Utf16String const& key)
{
    StorageLocation storage_location { storage_endpoint, storage_key, key };
    Optional<Utf16String> old_value;
    if (m_persisted_storage.has_value()) {
        auto removal = [&]() -> ErrorOr<void> {
            old_value = TRY(m_persisted_storage->get_item(storage_location));
            if (old_value.has_value())
                TRY(m_persisted_storage->delete_item(storage_location, *old_value));
            return {};
        }();
        if (removal.is_error()) {
            warnln("Unable to remove an item of the Web Storage of {}: {}", storage_key, removal.error());
            return false;
        }
    } else {
        old_value = m_transient_storage.get_item(storage_location);
        if (old_value.has_value())
            m_transient_storage.delete_item(storage_location);
    }

    if (old_value.has_value())
        notify({ StorageChange::Type::Removed, storage_endpoint, storage_key, key, move(old_value), {} });
    return true;
}

bool StorageJar::remove_items_accessed_since(UnixDateTime since)
{
    Vector<StorageBottleLocation> affected_bottles;
    if (m_persisted_storage.has_value()) {
        auto result = m_persisted_storage->delete_items_accessed_since(since);
        if (result.is_error()) {
            warnln("Unable to remove the Web Storage items accessed of late: {}", result.error());
            return false;
        }
        affected_bottles = result.release_value();
    } else {
        affected_bottles = m_transient_storage.delete_items_accessed_since(since);
    }

    for (auto const& bottle : affected_bottles)
        notify({ StorageChange::Type::Reset, bottle.storage_endpoint, bottle.storage_key, {}, {}, {} });
    return true;
}

bool StorageJar::clear_storage_key(StorageEndpointType storage_endpoint, String const& storage_key)
{
    auto had_items = true;
    if (m_persisted_storage.has_value()) {
        // NB: A clear that failed keeps the items and says so, so that nobody takes them for gone. Like every removal
        //     that failed, it is logged each time.
        auto clear = [&]() -> ErrorOr<void> {
            had_items = !TRY(m_persisted_storage->get_keys(storage_endpoint, storage_key)).is_empty();
            if (had_items)
                TRY(m_persisted_storage->clear(storage_endpoint, storage_key));
            return {};
        }();
        if (clear.is_error()) {
            warnln("Unable to clear the Web Storage of {}: {}", storage_key, clear.error());
            return false;
        }
    } else {
        had_items = !m_transient_storage.get_keys(storage_endpoint, storage_key).is_empty();
        m_transient_storage.clear(storage_endpoint, storage_key);
    }

    if (had_items)
        notify({ StorageChange::Type::Cleared, storage_endpoint, storage_key, {}, {}, {} });
    return true;
}

ErrorOr<void> StorageJar::clear_matching(StorageEndpointType endpoint, Function<bool(String const&)> const& matches)
{
    Vector<String> affected;
    if (m_persisted_storage.has_value())
        affected = TRY(m_persisted_storage->clear_matching(endpoint, matches));
    else
        affected = m_transient_storage.clear_matching(endpoint, matches);
    for (auto const& key : affected)
        notify({ StorageChange::Type::Cleared, endpoint, key, {}, {}, {} });
    return {};
}

void StorageJar::mark_accessed(StorageEndpointType storage_endpoint, String const& storage_key)
{
    if (!m_persisted_storage.has_value()) {
        m_transient_storage.mark_accessed(storage_endpoint, storage_key);
        return;
    }
    // NB: The access time only decides what clearing recent data removes, so the items stay usable without it.
    if (auto result = m_persisted_storage->mark_accessed(storage_endpoint, storage_key); result.is_error())
        m_persisted_storage->warn_of_failure("mark as accessed"sv, result.error());
}

u64 StorageJar::usage(String const& storage_key)
{
    if (!m_persisted_storage.has_value())
        return m_transient_storage.usage(storage_key);
    auto usage = m_persisted_storage->usage(storage_key);
    if (usage.is_error()) {
        m_persisted_storage->warn_of_failure("read"sv, usage.error());
        return 0;
    }
    return usage.value();
}

ErrorOr<u64> StorageJar::bottle_usage(StorageEndpointType storage_endpoint, String const& storage_key)
{
    if (!m_persisted_storage.has_value())
        return m_transient_storage.bottle_usage(storage_endpoint, storage_key);
    auto usage = m_persisted_storage->bottle_usage(storage_endpoint, storage_key);
    if (usage.is_error())
        m_persisted_storage->warn_of_failure("read"sv, usage.error());
    return usage;
}

Requests::CacheSizes StorageJar::estimate_storage_size_accessed_since(UnixDateTime since) const
{
    if (!m_persisted_storage.has_value())
        return m_transient_storage.estimate_storage_size_accessed_since(since);
    auto sizes = m_persisted_storage->estimate_storage_size_accessed_since(since);
    if (sizes.is_error()) {
        m_persisted_storage->warn_of_failure("read"sv, sizes.error());
        return {};
    }
    return sizes.value();
}

void StorageJar::clone_from(StorageJar const& other)
{
    VERIFY(!m_persisted_storage.has_value());
    VERIFY(!other.m_persisted_storage.has_value());
    m_transient_storage = other.m_transient_storage;
}

Optional<Utf16String> StorageJar::TransientStorage::get_item(StorageLocation const& key)
{
    auto bottle = m_bottles.get({ key.storage_endpoint, key.storage_key });
    if (!bottle.has_value())
        return {};

    if (auto entry = bottle->items.get(key.bottle_key); entry.has_value())
        return entry->value;

    return {};
}

Vector<StorageItem> StorageJar::TransientStorage::get_items(StorageEndpointType storage_endpoint, String const& storage_key)
{
    Vector<StorageItem> items;
    auto bottle = m_bottles.get({ storage_endpoint, storage_key });
    if (!bottle.has_value())
        return items;

    items.ensure_capacity(bottle->items.size());
    for (auto const& [bottle_key, entry] : bottle->items)
        items.unchecked_append({ bottle_key, entry.value });
    return items;
}

StorageSetResult StorageJar::TransientStorage::set_item(StorageLocation const& key, Utf16String const& value)
{
    auto& bottle = m_bottles.ensure({ key.storage_endpoint, key.storage_key });

    Optional<Utf16String> old_value;
    auto current_size = bottle.usage;
    auto last_access_time = UnixDateTime::now();

    if (auto entry = bottle.items.get(key.bottle_key); entry.has_value()) {
        last_access_time = max(last_access_time, entry->last_access_time);
        old_value = entry->value;
        current_size -= entry->quota_size;
    }

    auto new_size = item_quota_size(key.bottle_key, value);
    if (auto quota = quota_for(key.storage_endpoint); quota.has_value() && current_size + new_size > *quota)
        return StorageOperationError::QuotaExceededError;

    bottle.items.set(key.bottle_key, { value, last_access_time, new_size });
    bottle.usage = current_size + new_size;
    return old_value;
}

void StorageJar::TransientStorage::delete_item(StorageLocation const& key)
{
    auto bottle = m_bottles.get({ key.storage_endpoint, key.storage_key });
    if (!bottle.has_value())
        return;

    if (auto entry = bottle->items.take(key.bottle_key); entry.has_value())
        bottle->usage -= entry->quota_size;
}

Vector<StorageBottleLocation> StorageJar::TransientStorage::delete_items_accessed_since(UnixDateTime since)
{
    Vector<StorageBottleLocation> affected_bottles;
    for (auto& [location, bottle] : m_bottles) {
        auto removed = bottle.items.remove_all_matching([&](auto const&, auto const& entry) {
            if (entry.last_access_time < since)
                return false;
            bottle.usage -= entry.quota_size;
            return true;
        });
        if (removed)
            affected_bottles.append(location);
    }
    return affected_bottles;
}

void StorageJar::TransientStorage::mark_accessed(StorageEndpointType storage_endpoint, String const& storage_key)
{
    auto bottle = m_bottles.get({ storage_endpoint, storage_key });
    if (!bottle.has_value())
        return;

    auto now = UnixDateTime::now();
    for (auto& entry : bottle->items)
        entry.value.last_access_time = max(entry.value.last_access_time, now);
}

u64 StorageJar::TransientStorage::bottle_usage(StorageEndpointType storage_endpoint, String const& storage_key)
{
    auto bottle = m_bottles.get({ storage_endpoint, storage_key });
    return bottle.has_value() ? bottle->usage : 0;
}

void StorageJar::TransientStorage::clear(StorageEndpointType storage_endpoint, String const& storage_key)
{
    m_bottles.remove({ storage_endpoint, storage_key });
}

Vector<String> StorageJar::TransientStorage::clear_matching(StorageEndpointType endpoint, Function<bool(String const&)> const& matches)
{
    Vector<String> affected;
    m_bottles.remove_all_matching([&](auto const& location, auto const& bottle) {
        if (location.storage_endpoint != endpoint || !matches(location.storage_key))
            return false;
        if (!bottle.items.is_empty())
            affected.append(location.storage_key);
        return true;
    });
    return affected;
}

Vector<Utf16String> StorageJar::TransientStorage::get_keys(StorageEndpointType storage_endpoint, String const& storage_key)
{
    auto bottle = m_bottles.get({ storage_endpoint, storage_key });
    if (!bottle.has_value())
        return {};
    return bottle->items.keys();
}

Vector<String> StorageJar::storage_keys_in_range(String const& first, String const& end) const
{
    if (m_persisted_storage.has_value())
        return m_persisted_storage->storage_keys_in_range(first, end);
    return {};
}

Requests::CacheSizes StorageJar::TransientStorage::estimate_storage_size_accessed_since(UnixDateTime since) const
{
    Requests::CacheSizes sizes;

    for (auto const& [location, bottle] : m_bottles) {
        for (auto const& [bottle_key, entry] : bottle.items) {
            auto size = location.storage_key.byte_count() + entry.quota_size;
            sizes.total += size;

            if (entry.last_access_time >= since)
                sizes.since_requested_time += size;
        }
    }

    return sizes;
}

void StorageJar::PersistedStorage::warn_of_failure(StringView operation, Error const& error) const
{
    if (has_warned_of_failure)
        return;
    has_warned_of_failure = true;
    warnln("Web Storage was unable to {} in the profile's database, which may be read-only or full: {}", operation, error);
}

ErrorOr<Optional<Utf16String>> StorageJar::PersistedStorage::get_item(StorageLocation const& key)
{
    Optional<Utf16String> result;

    TRY(database->try_execute_statement(
        statements.get_item,
        [&](auto statement_id) -> ErrorOr<void> {
            result = database->result_column<Utf16String>(statement_id, 0);
            return {};
        },
        to_underlying(key.storage_endpoint),
        key.storage_key,
        key.bottle_key));

    return result;
}

ErrorOr<Vector<StorageItem>> StorageJar::PersistedStorage::get_items(StorageEndpointType storage_endpoint, String const& storage_key)
{
    Vector<StorageItem> items;

    TRY(database->try_execute_statement(
        statements.get_items,
        [&](auto statement_id) -> ErrorOr<void> {
            items.append({ database->result_column<Utf16String>(statement_id, 0), database->result_column<Utf16String>(statement_id, 1) });
            return {};
        },
        to_underlying(storage_endpoint),
        storage_key));

    return items;
}

StorageSetResult StorageJar::PersistedStorage::set_item(StorageLocation const& key, Utf16String const& value)
{
    auto result = [&]() -> ErrorOr<StorageSetResult> {
        // NB: The usage is read first, so that a write by another browser process in between shows in the next data version.
        auto usage = TRY(bottle_usage(key.storage_endpoint, key.storage_key));
        auto old_value = TRY(get_item(key));

        auto old_size = old_value.has_value() ? item_quota_size(key.bottle_key, *old_value) : 0;
        auto new_size = item_quota_size(key.bottle_key, value);
        if (auto quota = quota_for(key.storage_endpoint); quota.has_value() && usage + new_size > *quota + old_size)
            return StorageSetResult { StorageOperationError::QuotaExceededError };

        StorageBottleLocation bottle { key.storage_endpoint, key.storage_key };
        bottle_usages.remove(bottle);
        TRY(database->try_execute_statement(
            statements.set_item,
            {},
            to_underlying(key.storage_endpoint),
            key.storage_key,
            key.bottle_key,
            value,
            UnixDateTime::now()));
        bottle_usages.set(move(bottle), usage - old_size + new_size);

        return StorageSetResult { move(old_value) };
    }();

    // NB: A value that cannot be stored is refused as one over the quota is, as other browsers do.
    if (result.is_error()) {
        warn_of_failure("store an item"sv, result.error());
        return StorageOperationError::QuotaExceededError;
    }
    return result.release_value();
}

ErrorOr<void> StorageJar::PersistedStorage::delete_item(StorageLocation const& key, Utf16String const& value)
{
    StorageBottleLocation bottle { key.storage_endpoint, key.storage_key };
    auto usage = bottle_usages.take(bottle);
    TRY(database->try_execute_statement(
        statements.delete_item,
        {},
        to_underlying(key.storage_endpoint),
        key.storage_key,
        key.bottle_key));
    if (usage.has_value())
        bottle_usages.set(move(bottle), *usage - item_quota_size(key.bottle_key, value));
    return {};
}

ErrorOr<Vector<StorageBottleLocation>> StorageJar::PersistedStorage::delete_items_accessed_since(UnixDateTime since)
{
    Vector<StorageBottleLocation> affected_bottles;

    TRY(database->try_execute_statement(
        statements.bottles_accessed_since,
        [&](auto statement_id) -> ErrorOr<void> {
            affected_bottles.append({ static_cast<StorageEndpointType>(database->result_column<i64>(statement_id, 0)), database->result_column<String>(statement_id, 1) });
            return {};
        },
        since));

    bottle_usages.clear();
    TRY(database->try_execute_statement(statements.delete_items_accessed_since, {}, since));
    return affected_bottles;
}

ErrorOr<void> StorageJar::PersistedStorage::mark_accessed(StorageEndpointType storage_endpoint, String const& storage_key)
{
    return database->try_execute_statement(
        statements.mark_accessed,
        {},
        UnixDateTime::now(),
        to_underlying(storage_endpoint),
        storage_key);
}

ErrorOr<u64> StorageJar::PersistedStorage::bottle_usage(StorageEndpointType storage_endpoint, String const& storage_key)
{
    // https://www.sqlite.org/pragma.html#pragma_data_version
    i64 data_version = 0;
    TRY(database->try_execute_statement(
        statements.data_version,
        [&](auto statement_id) -> ErrorOr<void> {
            data_version = database->result_column<i64>(statement_id, 0);
            return {};
        }));
    if (data_version != bottle_usages_data_version) {
        bottle_usages.clear();
        bottle_usages_data_version = data_version;
    }

    StorageBottleLocation bottle { storage_endpoint, storage_key };
    if (auto usage = bottle_usages.get(bottle); usage.has_value())
        return *usage;

    u64 current_size_in_bytes = 0;
    TRY(database->try_execute_statement(
        statements.calculate_bottle_size,
        [&](auto statement_id) -> ErrorOr<void> {
            current_size_in_bytes = static_cast<u64>(database->result_column<i64>(statement_id, 0));
            return {};
        },
        to_underlying(storage_endpoint),
        storage_key));
    bottle_usages.set(move(bottle), current_size_in_bytes);
    return current_size_in_bytes;
}

ErrorOr<Vector<String>> StorageJar::PersistedStorage::clear_matching(StorageEndpointType endpoint, Function<bool(String const&)> const& matches)
{
    Vector<String> affected;
    TRY(database->transaction([&]() -> ErrorOr<void> {
        TRY(database->try_execute_statement(
            statements.storage_keys_for_endpoint,
            [&](auto statement_id) -> ErrorOr<void> {
                auto key = database->result_column<String>(statement_id, 0);
                if (matches(key))
                    affected.append(move(key));
                return {};
            },
            to_underlying(endpoint)));
        for (auto const& key : affected)
            TRY(clear(endpoint, key));
        return {};
    }));
    return affected;
}

ErrorOr<void> StorageJar::PersistedStorage::clear(StorageEndpointType storage_endpoint, String const& storage_key)
{
    bottle_usages.remove({ storage_endpoint, storage_key });
    return database->try_execute_statement(
        statements.clear,
        {},
        to_underlying(storage_endpoint),
        storage_key);
}

ErrorOr<Vector<Utf16String>> StorageJar::PersistedStorage::get_keys(StorageEndpointType storage_endpoint, String const& storage_key)
{
    Vector<Utf16String> keys;

    TRY(database->try_execute_statement(
        statements.get_keys,
        [&](auto statement_id) -> ErrorOr<void> {
            keys.append(database->result_column<Utf16String>(statement_id, 0));
            return {};
        },
        to_underlying(storage_endpoint),
        storage_key));

    return keys;
}

ErrorOr<u64> StorageJar::PersistedStorage::usage(String const& storage_key)
{
    u64 current_size_in_bytes = 0;
    TRY(database->try_execute_statement(
        statements.calculate_size,
        [&](auto statement_id) -> ErrorOr<void> {
            current_size_in_bytes = static_cast<u64>(database->result_column<i64>(statement_id, 0));
            return {};
        },
        storage_key));
    return current_size_in_bytes;
}

ErrorOr<Requests::CacheSizes> StorageJar::PersistedStorage::estimate_storage_size_accessed_since(UnixDateTime since) const
{
    Requests::CacheSizes sizes;

    TRY(database->try_execute_statement(
        statements.estimate_storage_size_accessed_since,
        [&](auto statement_id) -> ErrorOr<void> { sizes.since_requested_time = static_cast<u64>(database->result_column<i64>(statement_id, 0)); return {}; },
        since));

    TRY(database->try_execute_statement(
        statements.estimate_storage_size_accessed_since,
        [&](auto statement_id) -> ErrorOr<void> { sizes.total = static_cast<u64>(database->result_column<i64>(statement_id, 0)); return {}; },
        UnixDateTime::earliest()));

    return sizes;
}

u64 StorageJar::TransientStorage::usage(String const& storage_key)
{
    u64 current_size_in_bytes = 0;
    for (auto const& [location, bottle] : m_bottles) {
        if (location.storage_key == storage_key)
            current_size_in_bytes += bottle.usage;
    }
    return current_size_in_bytes;
}

Vector<String> StorageJar::PersistedStorage::storage_keys_in_range(String const& first, String const& end) const
{
    Vector<String> storage_keys;
    auto result = database->try_execute_statement(
        statements.storage_keys_in_range,
        [&](auto statement_id) -> ErrorOr<void> {
            storage_keys.append(database->result_column<String>(statement_id, 0));
            return {};
        },
        to_underlying(StorageEndpointType::LocalStorage), first, end);
    if (result.is_error())
        warnln("Unable to list the storage keys of Web Storage: {}", result.error());
    return storage_keys;
}

}
