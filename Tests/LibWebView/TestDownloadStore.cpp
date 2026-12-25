/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NumericLimits.h>
#include <LibDatabase/Database.h>
#include <LibTest/TestCase.h>
#include <LibWebView/DownloadStore.h>
#include <LibWebView/FileDownloader.h>
#include <LibWebView/RustFFI.h>

static NonnullRefPtr<Database::Database> create_database()
{
    return MUST(Database::Database::create_memory_backed());
}

static NonnullOwnPtr<WebView::DownloadStore> create_store(Database::Database& database)
{
    EXPECT_EQ(MUST(WebView::DownloadStore::migrate_schema(database)), Database::MigrationOutcome::Success);
    return MUST(WebView::DownloadStore::create(database));
}

static WebView::FFI::FfiBytes bytes(StringView string)
{
    return { string.bytes().data(), string.length() };
}

static ByteString string(WebView::FFI::FfiBytes bytes)
{
    return StringView { ReadonlyBytes { bytes.data, bytes.length } };
}

static WebView::FFI::DownloadRecord example_download(i64 id = 7)
{
    return {
        .id = id,
        .url = bytes("https://cdn.example.com/big.iso"sv),
        .display_url = bytes("https://example.com/big.iso"sv),
        .destination = bytes("/home/anon/Downloads/big.iso"sv),
        .temporary_destination = bytes("/home/anon/Downloads/big.iso.7.abc.download"sv),
        .total_size = 4096,
        .etag = bytes("\"abc123\""sv),
        .last_modified = bytes(""sv),
        .segments = bytes("[1]"sv),
        .created_time = 1000,
        .can_restart_from_zero = true,
        .may_replace_destination = true,
        .same_site_context = { .is_same_site = false, .is_top_level_navigation = true, .is_safe_method = true },
    };
}

static Vector<i64> resumable_ids(WebView::DownloadStore& store)
{
    Vector<i64> ids;
    store.for_each_resumable_download([&](auto const& download) { ids.append(download.id); });
    return ids;
}

static void check_only_download(WebView::DownloadStore& store, Function<void(WebView::FFI::DownloadRecord const&)> const& check)
{
    EXPECT_EQ(resumable_ids(store).size(), 1u);
    store.for_each_resumable_download(check);
}

TEST_CASE(downloads_round_trip)
{
    auto database = create_database();
    auto store = create_store(database);

    store->save_download(example_download());

    check_only_download(*store, [](WebView::FFI::DownloadRecord const& download) {
        EXPECT_EQ(download.id, 7);
        EXPECT_EQ(string(download.url), "https://cdn.example.com/big.iso"sv);
        EXPECT_EQ(string(download.display_url), "https://example.com/big.iso"sv);
        EXPECT_EQ(string(download.destination), "/home/anon/Downloads/big.iso"sv);
        EXPECT_EQ(string(download.temporary_destination), "/home/anon/Downloads/big.iso.7.abc.download"sv);
        EXPECT_EQ(download.total_size, 4096);
        EXPECT_EQ(string(download.etag), "\"abc123\""sv);
        EXPECT_EQ(string(download.last_modified), ""sv);
        EXPECT_EQ(string(download.segments), "[1]"sv);
        EXPECT_EQ(download.created_time, 1000);
        EXPECT(download.can_restart_from_zero);
        EXPECT(download.may_replace_destination);
        EXPECT(!download.same_site_context.is_same_site);
        EXPECT(download.same_site_context.is_top_level_navigation);
        EXPECT(download.same_site_context.is_safe_method);
    });
}

TEST_CASE(paths_that_are_not_valid_utf8_round_trip)
{
    auto database = create_database();
    auto store = create_store(database);

    auto download = example_download();
    download.destination = bytes("/home/\xff/Downloads/file-\xfe.bin"sv);
    download.temporary_destination = bytes("/home/\xff/Downloads/file-\xfe.bin.7.abc.download"sv);
    store->save_download(download);

    check_only_download(*store, [](WebView::FFI::DownloadRecord const& download) {
        EXPECT_EQ(string(download.destination), "/home/\xff/Downloads/file-\xfe.bin"sv);
        EXPECT_EQ(string(download.temporary_destination), "/home/\xff/Downloads/file-\xfe.bin.7.abc.download"sv);
    });
}

TEST_CASE(sqlite_integer_boundaries_round_trip)
{
    auto database = create_database();
    auto store = create_store(database);

    auto download = example_download(NumericLimits<i64>::max());
    download.total_size = NumericLimits<i64>::max();
    store->save_download(download);

    check_only_download(*store, [](WebView::FFI::DownloadRecord const& download) {
        EXPECT_EQ(download.id, NumericLimits<i64>::max());
        EXPECT_EQ(download.total_size, NumericLimits<i64>::max());
    });
    EXPECT_EQ(store->maximum_download_id(), NumericLimits<i64>::max());
}

TEST_CASE(negative_records_are_not_saved)
{
    auto database = create_database();
    auto store = create_store(database);

    store->save_download(example_download(-1));
    auto negative_size = example_download(1);
    negative_size.total_size = -1;
    store->save_download(negative_size);

    auto count = MUST(database->prepare_statement("SELECT COUNT(*) FROM Downloads;"sv));
    i64 stored_records = -1;
    database->execute_statement(count, [&](auto statement_id) -> ErrorOr<void> {
        stored_records = database->result_column<i64>(statement_id, 0);
        return {};
    });
    EXPECT_EQ(stored_records, 0);
}

TEST_CASE(corrupt_numeric_fields_are_skipped)
{
    auto database = create_database();
    auto store = create_store(database);

    store->save_download(example_download(1));
    store->save_download(example_download(2));
    store->save_download(example_download(3));
    MUST(database->execute_raw(R"#(
        UPDATE Downloads SET id = -1 WHERE id = 1;
        UPDATE Downloads SET total_size = -1 WHERE id = 2;
        UPDATE Downloads SET total_size = 'not an integer' WHERE id = 3;
    )#"));

    EXPECT(resumable_ids(*store).is_empty());

    store->remove_download(2);
    store->remove_download(3);
    EXPECT_EQ(store->maximum_download_id(), 0);
}

TEST_CASE(saving_a_download_again_replaces_its_segments)
{
    auto database = create_database();
    auto store = create_store(database);

    store->save_download(example_download());

    auto updated = example_download();
    updated.segments = bytes("[2]"sv);
    updated.can_restart_from_zero = false;
    store->save_download(updated);

    check_only_download(*store, [](WebView::FFI::DownloadRecord const& download) {
        EXPECT_EQ(string(download.segments), "[2]"sv);
        EXPECT(!download.can_restart_from_zero);
    });
}

TEST_CASE(downloads_can_be_removed)
{
    auto database = create_database();
    auto store = create_store(database);

    store->save_download(example_download(1));
    store->save_download(example_download(2));
    store->remove_download(1);

    EXPECT_EQ(resumable_ids(*store), (Vector<i64> { 2 }));

    store->remove_download(99);
    EXPECT_EQ(resumable_ids(*store), (Vector<i64> { 2 }));
}

TEST_CASE(maximum_download_id_outlives_the_rows_it_counted)
{
    auto database = create_database();
    auto store = create_store(database);

    EXPECT_EQ(store->maximum_download_id(), 0u);

    store->save_download(example_download(4));
    store->save_download(example_download(9));
    EXPECT_EQ(store->maximum_download_id(), 9u);

    store->remove_download(9);
    EXPECT_EQ(store->maximum_download_id(), 4u);
}

TEST_CASE(a_disabled_store_remembers_nothing)
{
    auto store = WebView::DownloadStore::create_disabled();

    store->save_download(example_download());

    EXPECT(resumable_ids(*store).is_empty());
    EXPECT_EQ(store->maximum_download_id(), 0u);

    store->remove_download(7);
}

TEST_CASE(a_database_left_at_an_older_schema_is_brought_forward)
{
    auto database = create_database();

    MUST(database->execute_raw(R"#(
        CREATE TABLE Downloads (
            id INTEGER PRIMARY KEY,
            url TEXT NOT NULL,
            display_url TEXT NOT NULL,
            destination TEXT NOT NULL,
            temporary_destination TEXT NOT NULL,
            total_size INTEGER NOT NULL,
            etag TEXT NOT NULL,
            last_modified TEXT NOT NULL,
            segments TEXT NOT NULL,
            created_time INTEGER NOT NULL,
            updated_time INTEGER NOT NULL
        );
        CREATE TABLE SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL);
        INSERT INTO SchemaVersions (store, version) VALUES ('Downloads', 1);
        INSERT INTO Downloads VALUES (5, 'https://example.com/a', 'https://example.com/a', '/tmp/a', '/tmp/a.download', 4096, '"e"', '', '[{"start":0,"end":4095,"next":100}]', 10, 10);
    )#"));

    EXPECT_EQ(MUST(WebView::DownloadStore::migrate_schema(database)), Database::MigrationOutcome::Success);

    auto store = MUST(WebView::DownloadStore::create(database));

    check_only_download(*store, [](WebView::FFI::DownloadRecord const& download) {
        EXPECT_EQ(download.id, 5);
        EXPECT_EQ(string(download.destination), "/tmp/a"sv);
        EXPECT_EQ(string(download.temporary_destination), "/tmp/a.download"sv);
        EXPECT_EQ(string(download.segments), "[{\"start\":0,\"end\":4095,\"next\":100}]"sv);
        EXPECT(!download.can_restart_from_zero);
    });

    store->save_download(example_download(6));
    EXPECT_EQ(resumable_ids(*store), (Vector<i64> { 5, 6 }));
}

TEST_CASE(migrating_an_already_migrated_schema_is_a_no_op)
{
    auto database = create_database();

    EXPECT_EQ(MUST(WebView::DownloadStore::migrate_schema(database)), Database::MigrationOutcome::Success);
    EXPECT_EQ(MUST(WebView::DownloadStore::migrate_schema(database)), Database::MigrationOutcome::Success);
    EXPECT_EQ(MUST(WebView::DownloadStore::migrate_schema(database, Database::MigrationMode::CheckOnly)), Database::MigrationOutcome::Success);
}

TEST_CASE(estimated_time_remaining)
{
    WebView::FileDownloader::Download download {
        .id = 1,
        .is_private = WebView::IsPrivate::No,
        .url = URL::about_blank(),
        .destination = LexicalPath { "/tmp/file"sv },
        .status = WebView::FileDownloader::DownloadStatus::InProgress,
        .downloaded_size = 400,
        .total_size = 1000,
        .error = {},
        .can_resume = true,
        .bytes_per_second = {},
        .is_waiting_to_retry = false,
        .created_time = {},
    };

    EXPECT(!download.estimated_time_remaining().has_value());

    download.bytes_per_second = 100;
    EXPECT_EQ(download.estimated_time_remaining(), AK::Duration::from_seconds(6));

    download.downloaded_size = 1000;
    EXPECT(!download.estimated_time_remaining().has_value());

    download.downloaded_size = 400;
    download.total_size = {};
    EXPECT(!download.estimated_time_remaining().has_value());

    download.total_size = 1000;
    download.bytes_per_second = 0;
    EXPECT(!download.estimated_time_remaining().has_value());
}
