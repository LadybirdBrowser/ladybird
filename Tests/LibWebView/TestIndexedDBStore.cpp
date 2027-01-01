/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/Vector.h>
#include <LibDatabase/Database.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibTest/TestCase.h>
#include <LibWebView/IndexedDBStore.h>

namespace {

struct Row {
    ByteBuffer database;
    u64 store { 0 };
    ByteBuffer key;
    Optional<ByteBuffer> value;
    size_t value_length { 0 };
    ByteBuffer index_keys;
};

struct Rows {
    Vector<ByteBuffer> database_names;
    Vector<ByteBuffer> metadata;
    Vector<Row> records;
};

}

static ReadonlyBytes bytes(StringView string)
{
    return string.bytes();
}

static Rows load(WebView::IndexedDBStore& store, StringView storage_key, size_t largest_value = 1024)
{
    Rows rows;
    store.load(
        storage_key,
        largest_value,
        [&](ReadonlyBytes name, ReadonlyBytes metadata) {
            rows.database_names.append(MUST(ByteBuffer::copy(name)));
            rows.metadata.append(MUST(ByteBuffer::copy(metadata)));
        },
        [&](ReadonlyBytes database, u64 object_store, ReadonlyBytes key, Optional<ReadonlyBytes> value, size_t value_length, ReadonlyBytes index_keys) {
            rows.records.append({ MUST(ByteBuffer::copy(database)), object_store, MUST(ByteBuffer::copy(key)), value.map([](auto bytes) { return MUST(ByteBuffer::copy(bytes)); }), value_length, MUST(ByteBuffer::copy(index_keys)) });
        });
    return rows;
}

static void write_database(WebView::IndexedDBStore& store, StringView storage_key, StringView database)
{
    store.begin_write(storage_key, bytes(database));
    store.put_metadata(bytes("shape"sv));
    store.put_record(1, bytes("a"sv), bytes("first"sv), bytes("index keys"sv));
    store.put_record(1, bytes("b"sv), bytes("second"sv), bytes(""sv));
    store.put_record(2, bytes("a"sv), bytes("other store"sv), bytes(""sv));
    store.end_write(false);
}

TEST_CASE(rows_outlive_the_store_that_wrote_them)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(WebView::IndexedDBStore::migrate_schema(*database)), Database::MigrationOutcome::Success);

    {
        auto store = TRY_OR_FAIL(WebView::IndexedDBStore::create(*database));
        write_database(*store, "https://example.com"sv, "db"sv);
        write_database(*store, "https://other.example"sv, "db"sv);

        store->begin_write("https://example.com"sv, bytes("db"sv));
        store->put_record(1, bytes("a"sv), bytes("replaced"sv), bytes(""sv));
        store->delete_record(1, bytes("b"sv));
        store->end_write(false);
    }

    auto store = TRY_OR_FAIL(WebView::IndexedDBStore::create(*database));
    auto rows = load(*store, "https://example.com"sv);
    EXPECT_EQ(rows.database_names.size(), 1u);
    EXPECT_EQ(rows.database_names[0].bytes(), bytes("db"sv));
    EXPECT_EQ(rows.metadata[0].bytes(), bytes("shape"sv));
    EXPECT_EQ(rows.records.size(), 2u);
    for (auto const& record : rows.records) {
        EXPECT_EQ(record.key.bytes(), bytes("a"sv));
        EXPECT_EQ(record.value->bytes(), bytes(record.store == 1 ? "replaced"sv : "other store"sv));
    }

    EXPECT_EQ(load(*store, "https://other.example"sv).records.size(), 3u);
    EXPECT_EQ(load(*store, "https://nowhere.example"sv).database_names.size(), 0u);
}

TEST_CASE(large_values_are_left_out_of_a_load_and_read_one_by_one)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(WebView::IndexedDBStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto store = TRY_OR_FAIL(WebView::IndexedDBStore::create(*database));
    write_database(*store, "https://example.com"sv, "db"sv);

    auto rows = load(*store, "https://example.com"sv, "first"sv.length());
    EXPECT_EQ(rows.records.size(), 3u);
    for (auto const& record : rows.records) {
        auto is_first = record.store == 1 && record.key.bytes() == bytes("a"sv);
        EXPECT_EQ(record.value.has_value(), is_first);
        if (is_first) {
            EXPECT_EQ(record.value->bytes(), bytes("first"sv));
            EXPECT_EQ(record.index_keys.bytes(), bytes("index keys"sv));
        }
        auto value = store->read_value("https://example.com"sv, record.database, record.store, record.key);
        EXPECT_EQ(value->size(), record.value_length);
    }

    EXPECT_EQ(store->read_value("https://example.com"sv, bytes("db"sv), 2, bytes("a"sv))->bytes(), bytes("other store"sv));
    EXPECT(!store->read_value("https://example.com"sv, bytes("db"sv), 2, bytes("b"sv)).has_value());
    EXPECT(!store->read_value("https://other.example"sv, bytes("db"sv), 2, bytes("a"sv)).has_value());
}

TEST_CASE(deleting_an_object_store_or_a_database_drops_its_rows)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(WebView::IndexedDBStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto store = TRY_OR_FAIL(WebView::IndexedDBStore::create(*database));
    write_database(*store, "https://example.com"sv, "db"sv);
    write_database(*store, "https://example.com"sv, "kept"sv);

    store->begin_write("https://example.com"sv, bytes("db"sv));
    store->delete_store(1);
    store->end_write(false);
    auto rows = load(*store, "https://example.com"sv);
    EXPECT_EQ(rows.records.size(), 4u);
    for (auto const& record : rows.records)
        EXPECT(record.database.bytes() == bytes("kept"sv) || record.store == 2);

    store->begin_write("https://example.com"sv, bytes("db"sv));
    store->delete_database();
    store->end_write(false);
    rows = load(*store, "https://example.com"sv);
    EXPECT_EQ(rows.database_names.size(), 1u);
    EXPECT_EQ(rows.database_names[0].bytes(), bytes("kept"sv));
    EXPECT_EQ(rows.records.size(), 3u);
}

TEST_CASE(newer_indexed_db_schema_reports_database_too_new)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());

    TRY_OR_FAIL(database->execute_raw("CREATE TABLE SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL);"));
    TRY_OR_FAIL(database->execute_raw("INSERT INTO SchemaVersions (store, version) VALUES ('IndexedDB', 99);"));

    EXPECT_EQ(TRY_OR_FAIL(WebView::IndexedDBStore::migrate_schema(*database)), Database::MigrationOutcome::DatabaseTooNew);
}

TEST_CASE(clearing_site_data_finds_and_deletes_the_storage_keys_written_since)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(WebView::IndexedDBStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto store = TRY_OR_FAIL(WebView::IndexedDBStore::create(*database));

    auto before = UnixDateTime::now();
    write_database(*store, "https://example.com"sv, "db"sv);
    write_database(*store, "https://other.example"sv, "db"sv);

    auto storage_keys = TRY_OR_FAIL(store->storage_keys_written_since(before));
    EXPECT_EQ(storage_keys.size(), 2u);
    auto later = UnixDateTime::now() + AK::Duration::from_seconds(60);
    EXPECT(TRY_OR_FAIL(store->storage_keys_written_since(later)).is_empty());

    // Updating the metadata after a clock rollback must preserve the newer write time.
    auto update = TRY_OR_FAIL(database->prepare_statement("UPDATE IndexedDBDatabases SET last_write = ? WHERE storage_key = ?;"sv));
    database->execute_statement(update, {}, later.milliseconds_since_epoch(), "https://example.com"_string);
    write_database(*store, "https://example.com"sv, "db"sv);
    EXPECT_EQ(TRY_OR_FAIL(store->storage_keys_written_since(later)), Vector<String> { "https://example.com"_string });

    auto sizes = store->estimate_size_written_since(before);
    EXPECT(sizes.total > 0);
    EXPECT_EQ(sizes.since_requested_time, sizes.total);

    store->delete_storage_key("https://example.com"sv);
    EXPECT_EQ(load(*store, "https://example.com"sv).database_names.size(), 0u);
    EXPECT_EQ(load(*store, "https://example.com"sv).records.size(), 0u);
    EXPECT_EQ(load(*store, "https://other.example"sv).records.size(), 3u);
    EXPECT_EQ(TRY_OR_FAIL(store->storage_keys_written_since(before)), Vector<String> { "https://other.example"_string });
    EXPECT(store->estimate_size_written_since(before).total < sizes.total);
}

TEST_CASE(a_durable_write_is_stored_like_any_other)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(WebView::IndexedDBStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto store = TRY_OR_FAIL(WebView::IndexedDBStore::create(*database));
    store->begin_write("https://example.com"sv, bytes("db"sv));
    store->put_metadata(bytes("shape"sv));
    EXPECT(store->end_write(true));

    size_t databases = 0;
    EXPECT(store->load("https://example.com"sv, 1024, [&](ReadonlyBytes, ReadonlyBytes metadata) { EXPECT_EQ(StringView { metadata }, "shape"sv); ++databases; }, [&](auto...) { }));
    EXPECT_EQ(databases, 1u);
}

TEST_CASE(a_failed_large_record_write_rolls_back_the_whole_batch)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(WebView::IndexedDBStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto store = TRY_OR_FAIL(WebView::IndexedDBStore::create(*database));
    auto large = TRY_OR_FAIL(ByteBuffer::create_zeroed(128 * KiB));
    auto origin = "https://example.com"sv;
    write_database(*store, origin, "db"sv);
    TRY_OR_FAIL(database->execute_raw("CREATE TRIGGER reject_large BEFORE INSERT ON IndexedDBRecords WHEN length(NEW.value) > 65536 BEGIN SELECT RAISE(ABORT, 'full'); END;"));
    store->begin_write(origin, bytes("db"sv));
    store->delete_record(1, bytes("a"sv));
    store->put_record(1, bytes("b"sv), large.bytes(), {});
    EXPECT(!store->end_write(false));
    auto first = store->read_value(origin, bytes("db"sv), 1, bytes("a"sv));
    EXPECT(first.has_value());
    EXPECT_EQ(first->bytes(), bytes("first"sv));
    auto second = store->read_value(origin, bytes("db"sv), 1, bytes("b"sv));
    EXPECT(second.has_value());
    EXPECT_EQ(second->bytes(), bytes("second"sv));

    TRY_OR_FAIL(database->execute_raw("DROP TRIGGER reject_large;"));
    store->begin_write(origin, bytes("db"sv));
    store->put_record(1, bytes("b"sv), large.bytes(), {});
    EXPECT(store->end_write(false));
    auto replaced = store->read_value(origin, bytes("db"sv), 1, bytes("b"sv));
    EXPECT(replaced.has_value());
    EXPECT_EQ(replaced->bytes(), large.bytes());
}

TEST_CASE(an_indexed_db_request_survives_its_ipc_buffer)
{
    auto decode = [](ReadonlyBytes bytes) {
        IPC::MessageBuffer buffer;
        IPC::Encoder encoder { buffer };
        MUST(encoder.encode(Web::IndexedDB::BackendRequest { bytes }));
        auto data = buffer.take_data();
        FixedMemoryStream stream { data.span() };
        Queue<IPC::Attachment> attachments;
        IPC::Decoder decoder { stream, attachments };
        return MUST(decoder.decode<Web::IndexedDB::BackendRequest>());
    };
    Web::IndexedDB::Backend backend;
    backend.connect_client(1, "https://example.com"sv);
    constexpr u8 list_databases[] { 2, 1, 0, 0, 0, 0, 0, 0, 0 };
    auto valid = decode(list_databases);
    EXPECT(backend.handle_request(1, valid));
    auto truncated = decode(ReadonlyBytes { list_databases, sizeof(list_databases) - 1 });
    EXPECT(!backend.handle_request(1, truncated));
}
