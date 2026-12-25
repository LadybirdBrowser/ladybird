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

static NonnullRefPtr<Database::Database> create_database()
{
    return MUST(Database::Database::create_memory_backed());
}

static NonnullOwnPtr<WebView::DownloadStore> create_store(Database::Database& database)
{
    EXPECT_EQ(MUST(WebView::DownloadStore::migrate_schema(database)), Database::MigrationOutcome::Success);
    return MUST(WebView::DownloadStore::create(database));
}

static WebView::DownloadRecord example_download(i64 id = 7)
{
    return WebView::DownloadRecord {
        .id = id,
        .url = "https://cdn.example.com/big.iso"_string,
        .display_url = "https://example.com/big.iso"_string,
        .destination = "/home/anon/Downloads/big.iso"sv,
        .temporary_destination = "/home/anon/Downloads/big.iso.7.abc.download"sv,
        .total_size = 4096,
        .etag = "\"abc123\""_string,
        .last_modified = {},
        .segments = { { 0, 2047, 1024 }, { 2048, 4095, 2048 } },
        .created_time = UnixDateTime::from_seconds_since_epoch(1000),
        .can_restart_from_zero = true,
        .may_replace_destination = true,
        .same_site_context = { .status = HTTP::Cookie::SameSiteStatus::CrossSite, .is_top_level_navigation = true, .is_safe_method = true },
    };
}

TEST_CASE(downloads_round_trip)
{
    auto database = create_database();
    auto store = create_store(database);

    store->save_download(example_download());

    auto downloads = store->resumable_downloads();
    EXPECT_EQ(downloads.size(), 1u);

    auto const& download = downloads.first();
    EXPECT_EQ(download.id, 7u);
    EXPECT_EQ(download.url, "https://cdn.example.com/big.iso"_string);
    EXPECT_EQ(download.display_url, "https://example.com/big.iso"_string);
    EXPECT_EQ(download.destination, "/home/anon/Downloads/big.iso"sv);
    EXPECT_EQ(download.temporary_destination, "/home/anon/Downloads/big.iso.7.abc.download"sv);
    EXPECT_EQ(download.total_size, 4096u);
    EXPECT_EQ(download.etag, "\"abc123\""_string);
    EXPECT(!download.last_modified.has_value());
    EXPECT_EQ(download.created_time, UnixDateTime::from_seconds_since_epoch(1000));
    EXPECT(download.can_restart_from_zero);
    EXPECT(download.may_replace_destination);
    EXPECT_EQ(download.same_site_context.status, HTTP::Cookie::SameSiteStatus::CrossSite);
    EXPECT(download.same_site_context.is_top_level_navigation);
    EXPECT(download.same_site_context.is_safe_method);

    EXPECT_EQ(download.segments.size(), 2u);
    EXPECT_EQ(download.segments[0].start_offset, 0u);
    EXPECT_EQ(download.segments[0].end_offset, 2047u);
    EXPECT_EQ(download.segments[0].next_offset, 1024u);
    EXPECT_EQ(download.segments[1].start_offset, 2048u);
    EXPECT_EQ(download.segments[1].end_offset, 4095u);
    EXPECT_EQ(download.segments[1].next_offset, 2048u);
}

TEST_CASE(unsplit_download_round_trip)
{
    auto database = create_database();
    auto store = create_store(database);

    auto download = example_download();
    download.segments = { { 0, NumericLimits<u64>::max(), 1024 } };
    store->save_download(download);

    auto downloads = store->resumable_downloads();
    EXPECT_EQ(downloads.size(), 1u);
    if (!downloads.is_empty()) {
        auto const& segments = downloads.first().segments;
        EXPECT_EQ(segments.size(), 1u);
        EXPECT_EQ(segments.first().start_offset, 0u);
        EXPECT_EQ(segments.first().end_offset, 4095u);
        EXPECT_EQ(segments.first().next_offset, 1024u);
    }
}

TEST_CASE(paths_that_are_not_valid_utf8_round_trip)
{
    auto database = create_database();
    auto store = create_store(database);

    auto download = example_download();
    download.destination = "/home/\xff/Downloads/file-\xfe.bin"sv;
    download.temporary_destination = "/home/\xff/Downloads/file-\xfe.bin.7.abc.download"sv;
    store->save_download(download);

    auto downloads = store->resumable_downloads();
    EXPECT_EQ(downloads.size(), 1u);
    EXPECT_EQ(downloads.first().destination, "/home/\xff/Downloads/file-\xfe.bin"sv);
    EXPECT_EQ(downloads.first().temporary_destination, "/home/\xff/Downloads/file-\xfe.bin.7.abc.download"sv);
}

TEST_CASE(sqlite_integer_boundaries_round_trip)
{
    auto database = create_database();
    auto store = create_store(database);

    auto download = example_download(NumericLimits<i64>::max());
    download.total_size = NumericLimits<i64>::max();
    store->save_download(download);

    auto downloads = store->resumable_downloads();
    EXPECT_EQ(downloads.size(), 1u);
    EXPECT_EQ(downloads.first().id, NumericLimits<i64>::max());
    EXPECT_EQ(downloads.first().total_size, NumericLimits<i64>::max());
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

    EXPECT(store->resumable_downloads().is_empty());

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
    updated.segments = { { 0, 4095, 3000 } };
    updated.can_restart_from_zero = false;
    store->save_download(updated);

    auto downloads = store->resumable_downloads();
    EXPECT_EQ(downloads.size(), 1u);
    EXPECT_EQ(downloads.first().segments.size(), 1u);
    EXPECT_EQ(downloads.first().segments[0].next_offset, 3000u);
    EXPECT(!downloads.first().can_restart_from_zero);
}

TEST_CASE(downloads_can_be_removed)
{
    auto database = create_database();
    auto store = create_store(database);

    store->save_download(example_download(1));
    store->save_download(example_download(2));
    store->remove_download(1);

    auto downloads = store->resumable_downloads();
    EXPECT_EQ(downloads.size(), 1u);
    EXPECT_EQ(downloads.first().id, 2u);

    store->remove_download(99);
    EXPECT_EQ(store->resumable_downloads().size(), 1u);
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

TEST_CASE(a_download_with_unreadable_segments_is_skipped)
{
    auto database = create_database();
    auto store = create_store(database);

    store->save_download(example_download(1));
    store->save_download(example_download(2));

    auto corrupt = MUST(database->prepare_statement("UPDATE Downloads SET segments = ? WHERE id = ?;"sv));
    database->execute_statement(corrupt, {}, "not json at all"_string, static_cast<i64>(1));

    auto downloads = store->resumable_downloads();
    EXPECT_EQ(downloads.size(), 1u);
    EXPECT_EQ(downloads.first().id, 2u);

    database->execute_statement(corrupt, {}, "[]"_string, static_cast<i64>(2));
    EXPECT(store->resumable_downloads().is_empty());
}

TEST_CASE(a_download_with_nonsensical_segment_offsets_is_skipped)
{
    auto database = create_database();
    auto store = create_store(database);

    auto save_with_segments = [&](u64 id, Vector<WebView::DownloadSegmentRecord> segments) {
        auto download = example_download(id);
        download.segments = move(segments);
        store->save_download(download);
    };

    save_with_segments(1, { { 0, 2047, 1024 }, { 2048, 4095, 2048 } });
    save_with_segments(2, { { 0, 2047, 1024 }, { 1024, 4095, 2048 } });
    save_with_segments(3, { { 0, 2047, 1024 }, { 4096, 4095, 4096 } });
    save_with_segments(4, { { 2047, 0, 0 } });
    save_with_segments(5, { { 1, 4095, 1 } });
    save_with_segments(6, { { 0, 2047, 4000 } });
    save_with_segments(7, { { 2048, 4095, 1024 } });

    auto downloads = store->resumable_downloads();
    EXPECT_EQ(downloads.size(), 1u);
    EXPECT_EQ(downloads.first().id, 1u);
}

TEST_CASE(a_disabled_store_remembers_nothing)
{
    auto store = WebView::DownloadStore::create_disabled();

    store->save_download(example_download());

    EXPECT(store->resumable_downloads().is_empty());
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

    auto downloads = store->resumable_downloads();
    EXPECT_EQ(downloads.size(), 1u);
    EXPECT_EQ(downloads.first().id, 5u);
    EXPECT_EQ(downloads.first().destination, "/tmp/a"sv);
    EXPECT_EQ(downloads.first().temporary_destination, "/tmp/a.download"sv);

    EXPECT(!downloads.first().can_restart_from_zero);

    store->save_download(example_download(6));
    EXPECT_EQ(store->resumable_downloads().size(), 2u);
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
