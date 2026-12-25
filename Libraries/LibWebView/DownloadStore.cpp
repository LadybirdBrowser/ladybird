/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/ByteString.h>
#include <AK/String.h>
#include <LibDatabase/Database.h>
#include <LibWebView/DownloadStore.h>
#include <LibWebView/StringFFI.h>
#include <LibWebView/Utilities.h>

namespace WebView {

static constexpr u32 DOWNLOAD_SCHEMA_BASELINE_VERSION = 1u;
static constexpr u32 DOWNLOAD_SCHEMA_RESTARTABILITY_VERSION = 2u;
static constexpr u32 DOWNLOAD_SCHEMA_REPLACEMENT_VERSION = 3u;
static constexpr u32 DOWNLOAD_SCHEMA_SAME_SITE_CONTEXT_VERSION = 4u;

ErrorOr<Database::MigrationOutcome> DownloadStore::migrate_schema(Database::Database& database, Database::MigrationMode mode)
{
    auto migrations = to_array<Database::Migration>({
        {
            .version = DOWNLOAD_SCHEMA_BASELINE_VERSION,
            .sql = R"#(
                CREATE TABLE IF NOT EXISTS Downloads (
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
            )#"sv,
        },
        {
            .version = DOWNLOAD_SCHEMA_RESTARTABILITY_VERSION,
            .sql = R"#(
                ALTER TABLE Downloads ADD COLUMN can_restart_from_zero INTEGER NOT NULL DEFAULT 0;
            )#"sv,
        },
        {
            .version = DOWNLOAD_SCHEMA_REPLACEMENT_VERSION,
            .sql = R"#(
                ALTER TABLE Downloads ADD COLUMN may_replace_destination INTEGER NOT NULL DEFAULT 0;
            )#"sv,
        },
        {
            .version = DOWNLOAD_SCHEMA_SAME_SITE_CONTEXT_VERSION,
            .sql = R"#(
                ALTER TABLE Downloads ADD COLUMN same_site INTEGER NOT NULL DEFAULT 1;
                ALTER TABLE Downloads ADD COLUMN top_level_navigation INTEGER NOT NULL DEFAULT 0;
                ALTER TABLE Downloads ADD COLUMN safe_method INTEGER NOT NULL DEFAULT 0;
            )#"sv,
        },
    });

    return database.migrate("Downloads"sv, migrations, mode);
}

ErrorOr<NonnullOwnPtr<DownloadStore>> DownloadStore::create(Database::Database& database)
{
    Statements statements {};

    statements.upsert_download = TRY(database.prepare_statement(R"#(
        INSERT INTO Downloads (
            id,
            url,
            display_url,
            destination,
            temporary_destination,
            total_size,
            etag,
            last_modified,
            segments,
            can_restart_from_zero,
            may_replace_destination,
            same_site,
            top_level_navigation,
            safe_method,
            created_time,
            updated_time
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            url = excluded.url,
            display_url = excluded.display_url,
            destination = excluded.destination,
            temporary_destination = excluded.temporary_destination,
            total_size = excluded.total_size,
            etag = excluded.etag,
            last_modified = excluded.last_modified,
            segments = excluded.segments,
            can_restart_from_zero = excluded.can_restart_from_zero,
            may_replace_destination = excluded.may_replace_destination,
            same_site = excluded.same_site,
            top_level_navigation = excluded.top_level_navigation,
            safe_method = excluded.safe_method,
            updated_time = excluded.updated_time;
    )#"sv));

    statements.delete_download = TRY(database.prepare_statement(R"#(
        DELETE FROM Downloads
        WHERE id = ?;
    )#"sv));

    statements.list_downloads = TRY(database.prepare_statement(R"#(
        SELECT id, url, display_url, destination, temporary_destination, total_size, etag, last_modified, segments, can_restart_from_zero, created_time, may_replace_destination, same_site, top_level_navigation, safe_method
        FROM Downloads
        ORDER BY id ASC;
    )#"sv));

    statements.maximum_download_id = TRY(database.prepare_statement(R"#(
        SELECT IFNULL(MAX(id), 0)
        FROM Downloads;
    )#"sv));

    return adopt_own(*new DownloadStore { database, move(statements) });
}

NonnullOwnPtr<DownloadStore> DownloadStore::create_disabled()
{
    return adopt_own(*new DownloadStore {});
}

static Atomic<bool> s_has_warned_of_write_failure { false };

DownloadStore::DownloadStore(Database::Database& database, Statements&& statements)
    : m_database(&database)
    , m_statements(move(statements))
{
}

DownloadStore::~DownloadStore() = default;

void DownloadStore::save_download(FFI::DownloadRecord const& download, UnixDateTime updated_at)
{
    if (!m_database)
        return;
    if (download.id < 0 || download.total_size < 0)
        return;

    auto text = [](FFI::FfiBytes bytes) { return MUST(String::from_utf8(string_view(bytes))); };
    auto result = m_database->try_execute_statement(
        m_statements.upsert_download,
        {},
        download.id,
        text(download.url),
        text(download.display_url),
        ByteString { string_view(download.destination) },
        ByteString { string_view(download.temporary_destination) },
        download.total_size,
        text(download.etag),
        text(download.last_modified),
        text(download.segments),
        download.can_restart_from_zero,
        download.may_replace_destination,
        download.same_site_context.is_same_site,
        download.same_site_context.is_top_level_navigation,
        download.same_site_context.is_safe_method,
        download.created_time,
        updated_at);
    warn_of_store_write_failure("download"sv, s_has_warned_of_write_failure, result);
}

void DownloadStore::remove_download(i64 id)
{
    if (!m_database)
        return;

    warn_of_store_delete_failure("download"sv, m_database->try_execute_statement(m_statements.delete_download, {}, id));
}

void DownloadStore::for_each_resumable_download(Function<void(FFI::DownloadRecord const&)> const& callback)
{
    if (!m_database)
        return;

    m_database->execute_statement(
        m_statements.list_downloads,
        [&](auto statement_id) -> ErrorOr<void> {
            auto id = m_database->result_i64_checked(statement_id, 0);
            auto total_size = m_database->result_i64_checked(statement_id, 5);
            if (id.is_error() || total_size.is_error() || id.value() < 0 || total_size.value() < 0)
                return {};

            auto text = [&](int column) { return m_database->result_column<ByteString>(statement_id, column); };
            auto flag = [&](int column) { return m_database->result_column<bool>(statement_id, column); };
            auto url = text(1);
            auto display_url = text(2);
            auto destination = text(3);
            auto temporary_destination = text(4);
            auto etag = text(6);
            auto last_modified = text(7);
            auto segments = text(8);

            callback({
                .id = id.value(),
                .url = ffi_bytes(url),
                .display_url = ffi_bytes(display_url),
                .destination = ffi_bytes(destination),
                .temporary_destination = ffi_bytes(temporary_destination),
                .total_size = total_size.value(),
                .etag = ffi_bytes(etag),
                .last_modified = ffi_bytes(last_modified),
                .segments = ffi_bytes(segments),
                .created_time = m_database->result_column<i64>(statement_id, 10),
                .can_restart_from_zero = flag(9),
                .may_replace_destination = flag(11),
                .same_site_context = {
                    .is_same_site = flag(12),
                    .is_top_level_navigation = flag(13),
                    .is_safe_method = flag(14),
                },
            });
            return {};
        });
}

i64 DownloadStore::maximum_download_id()
{
    if (!m_database)
        return 0;

    i64 maximum_id = 0;

    m_database->execute_statement(
        m_statements.maximum_download_id,
        [&](auto statement_id) -> ErrorOr<void> {
            auto id = m_database->result_i64_checked(statement_id, 0);
            if (!id.is_error() && id.value() >= 0)
                maximum_id = id.value();
            return {};
        });

    return maximum_id;
}

}
