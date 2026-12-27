/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/LexicalPath.h>
#include <AK/Utf8View.h>
#include <LibDatabase/Database.h>
#include <LibURL/Parser.h>
#include <LibURL/Site.h>
#include <LibWebView/DownloadStore.h>
#include <LibWebView/Utilities.h>

namespace WebView {

static constexpr u32 DOWNLOAD_SCHEMA_BASELINE_VERSION = 1u;
static constexpr u32 DOWNLOAD_SCHEMA_RESTARTABILITY_VERSION = 2u;
static constexpr u32 DOWNLOAD_SCHEMA_REPLACEMENT_VERSION = 3u;
static constexpr u32 DOWNLOAD_SCHEMA_SAME_SITE_CONTEXT_VERSION = 4u;

static constexpr u32 REQUEST_CONTEXT_SCHEMA_BASELINE_VERSION = 1u;

// NB: Older versions always include credentials, so they mustn't resume a download that leaves some out. Its segments are
//     in an object, which they don't read.
static String serialize_segments(Vector<DownloadSegmentRecord> const& segments, bool includes_credentials)
{
    JsonArray serialized;

    for (auto const& segment : segments) {
        JsonObject serialized_segment;
        serialized_segment.set("start"sv, segment.start_offset);
        serialized_segment.set("end"sv, segment.end_offset);
        serialized_segment.set("next"sv, segment.next_offset);

        serialized.must_append(move(serialized_segment));
    }

    if (includes_credentials)
        return serialized.serialized();

    JsonObject object;
    object.set("responsePolicy"sv, "default"sv);
    object.set("segments"sv, move(serialized));
    return object.serialized();
}

static Optional<Vector<DownloadSegmentRecord>> deserialize_segments(StringView serialized)
{
    auto json = JsonValue::from_string(serialized);
    if (json.is_error())
        return {};

    if (json.value().is_object()) {
        auto const& object = json.value().as_object();
        if (object.get_string("responsePolicy"sv) != "default"sv)
            return {};
        auto segments = object.get("segments"sv);
        if (!segments.has_value())
            return {};
        json = JsonValue { *segments };
    }
    if (!json.value().is_array())
        return {};

    Vector<DownloadSegmentRecord> segments;

    u64 expected_start = 0;

    for (auto const& value : json.value().as_array().values()) {
        if (!value.is_object())
            return {};

        auto const& object = value.as_object();
        auto start_offset = object.get_integer<u64>("start"sv);
        auto end_offset = object.get_integer<u64>("end"sv);
        auto next_offset = object.get_integer<u64>("next"sv);

        if (!start_offset.has_value() || !end_offset.has_value() || !next_offset.has_value())
            return {};

        if (*start_offset != expected_start || *end_offset < *start_offset)
            return {};
        if (*next_offset < *start_offset || *next_offset > *end_offset + 1)
            return {};

        expected_start = *end_offset + 1;
        segments.append({ *start_offset, *end_offset, *next_offset });
    }

    if (segments.is_empty())
        return {};

    return segments;
}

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

    if (auto outcome = TRY(database.migrate("Downloads"sv, migrations, mode)); outcome != Database::MigrationOutcome::Success)
        return outcome;

    // NB: A version that finds a store newer than it knows gives up the whole database, cookies included. So these are
    //     no columns of the Downloads table, but a store of their own, which such a version ignores. A context only
    //     counts for the attempt it was saved with: An older version that retries the download, or follows it to
    //     another URL, changes the temporary destination or the URL in the Downloads table, but not here.
    auto request_context_migrations = to_array<Database::Migration>({
        {
            .version = REQUEST_CONTEXT_SCHEMA_BASELINE_VERSION,
            .sql = R"#(
                CREATE TABLE IF NOT EXISTS DownloadRequestContexts (
                    id INTEGER PRIMARY KEY,
                    url TEXT NOT NULL,
                    temporary_destination TEXT NOT NULL,
                    started_by_page INTEGER NOT NULL,
                    same_site INTEGER NOT NULL,
                    original_same_site INTEGER NOT NULL,
                    fixed_same_site INTEGER NOT NULL,
                    top_level_site TEXT NOT NULL,
                    frame_site TEXT NOT NULL,
                    subframe_document INTEGER NOT NULL,
                    parent_site TEXT NOT NULL,
                    cross_site_ancestor INTEGER NOT NULL,
                    credentials INTEGER NOT NULL,
                    retry_credentials INTEGER NOT NULL
                );
            )#"sv,
        },
    });
    return database.migrate("DownloadRequestContexts"sv, request_context_migrations, mode);
}

ErrorOr<NonnullOwnPtr<DownloadStore>> DownloadStore::create(Database::Database& database)
{
    if (auto result = database.execute_raw("DELETE FROM DownloadRequestContexts WHERE id NOT IN (SELECT id FROM Downloads);"); result.is_error())
        dbgln("Unable to remove the request contexts of removed downloads: {}", result.error());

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

    statements.upsert_request_context = TRY(database.prepare_statement(R"#(
        INSERT INTO DownloadRequestContexts (
            id,
            url,
            temporary_destination,
            started_by_page,
            same_site,
            original_same_site,
            fixed_same_site,
            top_level_site,
            frame_site,
            subframe_document,
            parent_site,
            cross_site_ancestor,
            credentials,
            retry_credentials
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            url = excluded.url,
            temporary_destination = excluded.temporary_destination,
            started_by_page = excluded.started_by_page,
            same_site = excluded.same_site,
            original_same_site = excluded.original_same_site,
            fixed_same_site = excluded.fixed_same_site,
            top_level_site = excluded.top_level_site,
            frame_site = excluded.frame_site,
            subframe_document = excluded.subframe_document,
            parent_site = excluded.parent_site,
            cross_site_ancestor = excluded.cross_site_ancestor,
            credentials = excluded.credentials,
            retry_credentials = excluded.retry_credentials;
    )#"sv));

    statements.delete_download = TRY(database.prepare_statement(R"#(
        DELETE FROM Downloads
        WHERE id = ?;
    )#"sv));

    statements.delete_request_context = TRY(database.prepare_statement(R"#(
        DELETE FROM DownloadRequestContexts
        WHERE id = ?;
    )#"sv));

    statements.list_downloads = TRY(database.prepare_statement(R"#(
        SELECT Downloads.id, Downloads.url, display_url, destination, Downloads.temporary_destination, total_size, etag, last_modified, segments, can_restart_from_zero, created_time, may_replace_destination, Downloads.same_site, top_level_navigation, safe_method, Contexts.id IS NOT NULL, started_by_page, Contexts.same_site, original_same_site, fixed_same_site, top_level_site, frame_site, subframe_document, parent_site, cross_site_ancestor, credentials, retry_credentials
        FROM Downloads
        LEFT JOIN DownloadRequestContexts AS Contexts ON Contexts.id = Downloads.id AND Contexts.url = Downloads.url AND Contexts.temporary_destination = Downloads.temporary_destination
        ORDER BY Downloads.id ASC;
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

void DownloadStore::save_download(DownloadRecord const& download, UnixDateTime updated_at)
{
    if (!m_database)
        return;
    if (download.id < 0 || download.total_size < 0)
        return;

    auto const& request_context = download.request_context;
    auto site = [](Optional<Utf16String> const& site) { return site.has_value() ? site->to_utf8() : String {}; };
    auto is_same_site = request_context.same_site_context.status == HTTP::Cookie::SameSiteStatus::SameSite;

    auto includes_credentials = download.credentials == FileDownloader::RequestCredentials::Include && download.retry_credentials == FileDownloader::RequestCredentials::Include;

    auto result = m_database->transaction([&]() -> ErrorOr<void> {
        TRY(m_database->try_execute_statement(
            m_statements.upsert_download,
            {},
            download.id,
            download.url,
            download.display_url,
            download.destination,
            download.temporary_destination,
            download.total_size,
            download.etag.value_or(String {}),
            download.last_modified.value_or(String {}),
            serialize_segments(download.segments, includes_credentials),
            download.can_restart_from_zero,
            download.may_replace_destination,
            is_same_site,
            request_context.same_site_context.is_top_level_navigation,
            request_context.same_site_context.is_safe_method,
            download.created_time,
            updated_at));
        return m_database->try_execute_statement(
            m_statements.upsert_request_context,
            {},
            download.id,
            download.url,
            download.temporary_destination,
            request_context.is_started_by_page,
            is_same_site,
            request_context.original_same_site_status == HTTP::Cookie::SameSiteStatus::SameSite,
            request_context.has_fixed_same_site_status,
            site(request_context.top_level_site),
            site(request_context.frame_site),
            request_context.is_subframe_document,
            site(request_context.parent_site),
            request_context.has_cross_site_ancestor,
            static_cast<i64>(to_underlying(download.credentials)),
            static_cast<i64>(to_underlying(download.retry_credentials)));
    });
    warn_of_store_write_failure("download"sv, s_has_warned_of_write_failure, result);
}

void DownloadStore::remove_download(i64 id)
{
    if (!m_database)
        return;

    auto result = m_database->transaction([&]() -> ErrorOr<void> {
        TRY(m_database->try_execute_statement(m_statements.delete_download, {}, id));
        return m_database->try_execute_statement(m_statements.delete_request_context, {}, id);
    });
    warn_of_store_delete_failure("download"sv, result);
}

// NB: An older version's record doesn't have the page that the download is of. But a same-site download is of a page of
//     its own site, so the site of its URL stands for it as long as no redirect has led to another site. A record from
//     before schema version 4 calls every download same-site, though, so one with neither flag set may be of any page.
//     If the page isn't known, the download goes on without cookies and only from where it is, as a request without
//     them could save another file.
static void complete_request_context_of_older_version(DownloadRequestContext::Saved& request_context, bool& can_restart_from_zero, StringView url, StringView display_url)
{
    using HTTP::Cookie::SameSiteStatus;

    auto& context = request_context.same_site_context;
    auto original_url = URL::Parser::basic_parse(display_url);
    auto current_url = URL::Parser::basic_parse(url);
    auto is_same_site = context.status == SameSiteStatus::SameSite;
    auto is_at_another_site = !original_url.has_value() || !current_url.has_value() || !original_url->origin().is_same_site(current_url->origin());

    if (context.is_top_level_navigation) {
        request_context.original_same_site_status = context.status;
        if (is_same_site && is_at_another_site) {
            context.status = SameSiteStatus::CrossSite;
            can_restart_from_zero = false;
        }
        return;
    }

    if (is_same_site && !is_at_another_site && (context.is_safe_method || can_restart_from_zero)) {
        request_context.original_same_site_status = SameSiteStatus::SameSite;
        request_context.top_level_site = URL::Site::serialize_for_partitioning(original_url->origin());
        request_context.frame_site = request_context.top_level_site;
        context.is_safe_method = true;
        return;
    }

    context = {};
    can_restart_from_zero = false;
}

Vector<DownloadRecord> DownloadStore::resumable_downloads()
{
    if (!m_database)
        return {};

    Vector<DownloadRecord> downloads;

    m_database->execute_statement(
        m_statements.list_downloads,
        [&](auto statement_id) -> ErrorOr<void> {
            auto id = m_database->result_i64_checked(statement_id, 0);
            auto total_size = m_database->result_i64_checked(statement_id, 5);
            if (id.is_error() || total_size.is_error() || id.value() < 0 || total_size.value() < 0)
                return {};

            auto segments = deserialize_segments(m_database->result_column<String>(statement_id, 8));
            if (!segments.has_value())
                return {};

            // NB: Only a newer version can finish a download whose temporary file isn't next to its destination.
            if (LexicalPath::dirname(m_database->result_column<ByteString>(statement_id, 3)) != LexicalPath::dirname(m_database->result_column<ByteString>(statement_id, 4)))
                return {};

            auto flag = [&](int column) { return m_database->result_column<bool>(statement_id, column); };
            auto site = [&](int column) -> Optional<Utf16String> {
                auto site = m_database->result_column<ByteString>(statement_id, column);
                if (site.is_empty() || !Utf8View { site }.validate())
                    return {};
                return Utf16String::from_utf8(site);
            };
            auto credentials = [&](int column) {
                switch (m_database->result_column<i64>(statement_id, column)) {
                case to_underlying(FileDownloader::RequestCredentials::SameOrigin):
                    return FileDownloader::RequestCredentials::SameOrigin;
                case to_underlying(FileDownloader::RequestCredentials::Include):
                    return FileDownloader::RequestCredentials::Include;
                default:
                    return FileDownloader::RequestCredentials::Omit;
                }
            };
            auto same_site_status = [&](int column) {
                return flag(column) ? HTTP::Cookie::SameSiteStatus::SameSite : HTTP::Cookie::SameSiteStatus::CrossSite;
            };
            auto url = m_database->result_column<String>(statement_id, 1);
            auto display_url = m_database->result_column<String>(statement_id, 2);
            auto etag = m_database->result_column<String>(statement_id, 6);
            auto last_modified = m_database->result_column<String>(statement_id, 7);

            auto can_restart_from_zero = flag(9);
            DownloadRequestContext::Saved request_context {
                .same_site_context = {
                    .status = same_site_status(12),
                    .is_top_level_navigation = flag(13),
                    .is_safe_method = flag(14),
                },
            };
            auto download_credentials = FileDownloader::RequestCredentials::Include;
            auto retry_credentials = FileDownloader::RequestCredentials::Include;
            if (auto has_context = flag(15); has_context) {
                request_context.is_started_by_page = flag(16);
                request_context.same_site_context.status = same_site_status(17);
                request_context.original_same_site_status = same_site_status(18);
                request_context.has_fixed_same_site_status = flag(19);
                request_context.top_level_site = site(20);
                request_context.frame_site = site(21);
                request_context.is_subframe_document = flag(22);
                request_context.parent_site = site(23);
                request_context.has_cross_site_ancestor = flag(24);
                download_credentials = credentials(25);
                retry_credentials = credentials(26);
            } else {
                complete_request_context_of_older_version(request_context, can_restart_from_zero, url, display_url);
            }

            downloads.append(DownloadRecord {
                .id = id.value(),
                .url = move(url),
                .display_url = move(display_url),
                .destination = m_database->result_column<ByteString>(statement_id, 3),
                .temporary_destination = m_database->result_column<ByteString>(statement_id, 4),
                .total_size = total_size.value(),
                .etag = etag.is_empty() ? Optional<String> {} : Optional<String> { move(etag) },
                .last_modified = last_modified.is_empty() ? Optional<String> {} : Optional<String> { move(last_modified) },
                .segments = segments.release_value(),
                .created_time = m_database->result_column<UnixDateTime>(statement_id, 10),
                .can_restart_from_zero = can_restart_from_zero,
                .may_replace_destination = flag(11),
                .credentials = download_credentials,
                .retry_credentials = retry_credentials,
                .request_context = move(request_context),
            });

            return {};
        });

    return downloads;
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
