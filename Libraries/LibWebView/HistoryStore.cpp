/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/AnyOf.h>
#include <AK/Array.h>
#include <AK/Atomic.h>
#include <AK/Debug.h>
#include <AK/HashTable.h>
#include <AK/JsonArray.h>
#include <AK/Math.h>
#include <AK/NumericLimits.h>
#include <AK/QuickSort.h>
#include <AK/Utf8View.h>
#include <LibDatabase/Database.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebView/HistoryDebug.h>
#include <LibWebView/HistoryStore.h>
#include <LibWebView/URL.h>
#include <LibWebView/Utilities.h>

namespace WebView {

static constexpr auto DEFAULT_AUTOCOMPLETE_SUGGESTION_LIMIT = 8uz;
static constexpr size_t MINIMUM_TITLE_AUTOCOMPLETE_QUERY_LENGTH = 3;
static constexpr size_t MAXIMUM_URL_QUERY_FORMS = 3;
static constexpr i32 HISTORY_DATABASE_BUSY_TIMEOUT_MS = 250;

static constexpr u32 HISTORY_SCHEMA_BASELINE_VERSION = 1u;
static constexpr u32 HISTORY_SCHEMA_RANKING_SIGNALS_VERSION = 2u;
static constexpr u32 HISTORY_SCHEMA_OMNIBOX_ENGAGEMENTS_VERSION = 3u;
static constexpr u32 HISTORY_SCHEMA_FAVICON_STORE_VERSION = 4u;
static constexpr u32 HISTORY_SCHEMA_ROOT_FAVICON_VERSION = 5u;

static StringView autocomplete_searchable_url(StringView url)
{
    auto stripped_url = address_text_without_scheme(url);
    if (stripped_url.starts_with("www."sv, CaseSensitivity::CaseInsensitive))
        stripped_url = stripped_url.substring_view(4);

    return stripped_url;
}

static StringView autocomplete_url_query(StringView query)
{
    auto stripped_query = address_text_without_scheme(query);
    if (stripped_query.starts_with("www."sv, CaseSensitivity::CaseInsensitive))
        stripped_query = stripped_query.substring_view(4);

    return stripped_query;
}

static StringView autocomplete_title_query(StringView query)
{
    if (Utf8View { query }.length() < MINIMUM_TITLE_AUTOCOMPLETE_QUERY_LENGTH)
        return {};

    return query;
}

static StringView autocomplete_url_contains_query(StringView query)
{
    // Non-prefix URL matches get noisy very quickly, so only enable them
    // once the user has typed enough to disambiguate path fragments.
    if (Utf8View { query }.length() < MINIMUM_TITLE_AUTOCOMPLETE_QUERY_LENGTH)
        return {};

    return query;
}

static bool matches_query(HistoryEntry const& entry, StringView title_query, ReadonlySpan<String> url_prefix_queries, ReadonlySpan<String> url_contains_queries)
{
    auto searchable_url = autocomplete_searchable_url(entry.url.bytes_as_string_view());
    if (any_of(url_prefix_queries, [&](auto const& query) { return searchable_url.starts_with(query, CaseSensitivity::CaseInsensitive); }))
        return true;
    if (any_of(url_contains_queries, [&](auto const& query) { return searchable_url.contains(query, CaseSensitivity::CaseInsensitive); }))
        return true;

    return !title_query.is_empty()
        && entry.title.has_value()
        && entry.title->contains(title_query, CaseSensitivity::CaseInsensitive);
}

static u8 match_rank(HistoryEntry const& entry, StringView title_query, ReadonlySpan<String> url_prefix_queries)
{
    auto searchable_url = autocomplete_searchable_url(entry.url.bytes_as_string_view());

    Optional<u8> url_rank;
    for (auto const& url_query : url_prefix_queries) {
        if (!searchable_url.starts_with(url_query, CaseSensitivity::CaseInsensitive))
            continue;
        auto suffix = searchable_url.substring_view(url_query.bytes_as_string_view().length());
        u8 rank = 2;
        if (suffix.is_empty() || suffix == "/"sv)
            rank = 0;
        else if (suffix.starts_with('/') || suffix.starts_with(':'))
            rank = 1;
        url_rank = min(url_rank.value_or(rank), rank);
    }
    if (url_rank.has_value())
        return *url_rank;

    if (!title_query.is_empty() && entry.title.has_value() && entry.title->starts_with_bytes(title_query, CaseSensitivity::CaseInsensitive))
        return 3;

    return 4;
}

static void sort_matching_entries(Vector<HistoryEntry const*>& matches, StringView title_query, ReadonlySpan<String> url_prefix_queries)
{
    quick_sort(matches, [&](auto const* left, auto const* right) {
        auto left_rank = match_rank(*left, title_query, url_prefix_queries);
        auto right_rank = match_rank(*right, title_query, url_prefix_queries);
        if (left_rank != right_rank)
            return left_rank < right_rank;

        if (left->direct_visit_count != right->direct_visit_count)
            return left->direct_visit_count > right->direct_visit_count;

        if (left->decayed_direct_score != right->decayed_direct_score)
            return left->decayed_direct_score > right->decayed_direct_score;

        if (left->decayed_visit_score != right->decayed_visit_score)
            return left->decayed_visit_score > right->decayed_visit_score;

        if (left->visit_count != right->visit_count)
            return left->visit_count > right->visit_count;

        if (left->last_visited_time != right->last_visited_time)
            return left->last_visited_time > right->last_visited_time;

        return left->url < right->url;
    });
}

[[maybe_unused]] static ByteString log_history_entries(Vector<HistoryEntry> const& entries)
{
    Vector<String> suggestions;
    suggestions.ensure_capacity(entries.size());
    for (auto const& entry : entries)
        suggestions.unchecked_append(entry.url);
    return history_log_suggestions(suggestions);
}

ErrorOr<Database::MigrationOutcome> HistoryStore::migrate_schema(Database::Database& database, Database::MigrationMode mode)
{
    auto migrations = to_array<Database::Migration>({
        {
            .version = HISTORY_SCHEMA_BASELINE_VERSION,
            .sql = R"#(
                CREATE TABLE IF NOT EXISTS History (
                    url TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    favicon TEXT,
                    visit_count INTEGER NOT NULL,
                    last_visited_time INTEGER NOT NULL
                );

                CREATE INDEX IF NOT EXISTS HistoryLastVisitedTimeIndex
                ON History(last_visited_time DESC);
            )#"sv,
        },
        {
            .version = HISTORY_SCHEMA_RANKING_SIGNALS_VERSION,
            .sql = R"#(
                ALTER TABLE History ADD COLUMN direct_visit_count INTEGER NOT NULL DEFAULT 0;
                ALTER TABLE History ADD COLUMN last_qualifying_visit_time INTEGER NOT NULL DEFAULT 0;
                ALTER TABLE History ADD COLUMN last_direct_visit_time INTEGER NOT NULL DEFAULT 0;
                ALTER TABLE History ADD COLUMN decayed_visit_score REAL NOT NULL DEFAULT 0;
                ALTER TABLE History ADD COLUMN decayed_direct_score REAL NOT NULL DEFAULT 0;
                ALTER TABLE History ADD COLUMN score_updated_at INTEGER NOT NULL DEFAULT 0;

                UPDATE History
                SET last_qualifying_visit_time = last_visited_time,
                    decayed_visit_score = MIN(CAST(visit_count AS REAL), 8.0),
                    score_updated_at = last_visited_time;
            )#"sv,
        },
        {
            .version = HISTORY_SCHEMA_OMNIBOX_ENGAGEMENTS_VERSION,
            .sql = R"#(
                CREATE TABLE OmniboxEngagements (
                    normalized_input TEXT NOT NULL,
                    destination_kind INTEGER NOT NULL,
                    destination_key TEXT NOT NULL,
                    destination TEXT NOT NULL,
                    explicit_use_count INTEGER NOT NULL,
                    default_use_count INTEGER NOT NULL,
                    last_used_time INTEGER NOT NULL,
                    PRIMARY KEY (normalized_input, destination_kind, destination_key)
                );

                CREATE INDEX OmniboxEngagementsByInput
                ON OmniboxEngagements(destination_kind, normalized_input);
            )#"sv,
        },
        {
            .version = HISTORY_SCHEMA_FAVICON_STORE_VERSION,
            .sql = R"#(
                ALTER TABLE History DROP COLUMN favicon;
                ALTER TABLE History ADD COLUMN favicon_hash TEXT;
            )#"sv,
        },
        {
            .version = HISTORY_SCHEMA_ROOT_FAVICON_VERSION,
            .sql = R"#(
                ALTER TABLE History ADD COLUMN favicon_root_site TEXT;

                CREATE INDEX HistoryRootFaviconIndex
                ON History(favicon_root_site, last_visited_time DESC, url)
                WHERE favicon_root_site IS NOT NULL;
            )#"sv,
        },
    });

    return database.migrate("History"sv, migrations, mode);
}

ErrorOr<NonnullOwnPtr<HistoryStore>> HistoryStore::create(Database::Database& database)
{
    TRY(database.set_busy_timeout(HISTORY_DATABASE_BUSY_TIMEOUT_MS));

    if (auto database_path = database.database_path(); database_path.has_value())
        dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Opening persisted history store at {}", database_path->string());
    else
        dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Opening memory-backed persisted history store");

    Statements statements {};

    statements.upsert_entry = TRY(database.prepare_statement(R"#(
        INSERT INTO History (
            url,
            title,
            visit_count,
            last_visited_time,
            direct_visit_count,
            last_qualifying_visit_time,
            last_direct_visit_time,
            decayed_visit_score,
            decayed_direct_score,
            score_updated_at
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(url) DO UPDATE SET
            title = CASE
                WHEN excluded.title != '' THEN excluded.title
                ELSE History.title
            END,
            visit_count = excluded.visit_count,
            last_visited_time = excluded.last_visited_time,
            direct_visit_count = excluded.direct_visit_count,
            last_qualifying_visit_time = excluded.last_qualifying_visit_time,
            last_direct_visit_time = excluded.last_direct_visit_time,
            decayed_visit_score = excluded.decayed_visit_score,
            decayed_direct_score = excluded.decayed_direct_score,
            score_updated_at = excluded.score_updated_at;
    )#"sv));
    statements.update_title = TRY(database.prepare_statement(R"#(
        UPDATE History
        SET title = ?1
        WHERE url = ?2 AND title IS NOT ?1
        RETURNING 1;
    )#"sv));
    statements.update_favicon = TRY(database.prepare_statement(R"#(
        UPDATE History
        SET favicon_hash = ?, favicon_root_site = ?
        WHERE url = ?;
    )#"sv));
    statements.get_entry = TRY(database.prepare_statement(R"#(
        SELECT
            h.title,
            h.visit_count,
            h.last_visited_time,
            f.png_data,
            h.direct_visit_count,
            h.last_qualifying_visit_time,
            h.last_direct_visit_time,
            h.decayed_visit_score,
            h.decayed_direct_score,
            h.score_updated_at,
            COALESCE(h.favicon_root_site, '')
        FROM History AS h
        LEFT JOIN Favicons AS f ON ?2 AND f.hash = h.favicon_hash
        WHERE h.url = ?1;
    )#"sv));
    statements.get_root_favicon = TRY(database.prepare_statement(R"#(
        SELECT f.png_data
        FROM History AS h
        JOIN Favicons AS f ON f.hash = h.favicon_hash
        WHERE h.favicon_root_site = ?
        ORDER BY h.last_visited_time DESC, h.url ASC
        LIMIT 1;
    )#"sv));
    statements.get_favicon_for_urls_in_range = TRY(database.prepare_statement(R"#(
        SELECT f.png_data
        FROM History AS h
        JOIN Favicons AS f ON f.hash = h.favicon_hash
        WHERE h.url >= ?1 AND h.url < ?2
        ORDER BY h.last_visited_time DESC
        LIMIT 1;
    )#"sv));
    statements.search_entries = TRY(database.prepare_statement(R"#(
        SELECT
            h.url,
            h.title,
            h.visit_count,
            h.last_visited_time,
            f.png_data,
            h.direct_visit_count,
            h.last_qualifying_visit_time,
            h.last_direct_visit_time,
            h.decayed_visit_score,
            h.decayed_direct_score,
            h.score_updated_at,
            COALESCE(h.favicon_root_site, '')
        FROM (
            SELECT
                url,
                title,
                visit_count,
                last_visited_time,
                favicon_hash,
                favicon_root_site,
                direct_visit_count,
                last_qualifying_visit_time,
                last_direct_visit_time,
                decayed_visit_score,
                decayed_direct_score,
                score_updated_at,
                CASE
                    WHEN (?1 != '' AND LOWER(searchable_url) IN (LOWER(?1), LOWER(?1) || '/'))
                        OR (?5 != '' AND LOWER(searchable_url) IN (LOWER(?5), LOWER(?5) || '/'))
                        OR (?6 != '' AND LOWER(searchable_url) IN (LOWER(?6), LOWER(?6) || '/')) THEN 0
                    WHEN (?1 != '' AND (INSTR(LOWER(searchable_url), LOWER(?1) || '/') = 1
                            OR INSTR(LOWER(searchable_url), LOWER(?1) || ':') = 1))
                        OR (?5 != '' AND (INSTR(LOWER(searchable_url), LOWER(?5) || '/') = 1
                            OR INSTR(LOWER(searchable_url), LOWER(?5) || ':') = 1))
                        OR (?6 != '' AND (INSTR(LOWER(searchable_url), LOWER(?6) || '/') = 1
                            OR INSTR(LOWER(searchable_url), LOWER(?6) || ':') = 1)) THEN 1
                    WHEN (?1 != '' AND SUBSTR(LOWER(searchable_url), 1, LENGTH(?1)) = LOWER(?1))
                        OR (?5 != '' AND SUBSTR(LOWER(searchable_url), 1, LENGTH(?5)) = LOWER(?5))
                        OR (?6 != '' AND SUBSTR(LOWER(searchable_url), 1, LENGTH(?6)) = LOWER(?6)) THEN 2
                    WHEN ?3 != '' AND LOWER(title) LIKE LOWER(?3) || '%' THEN 3
                    ELSE 4
                END AS match_rank
            FROM (
                SELECT
                    url,
                    title,
                    visit_count,
                    last_visited_time,
                    favicon_hash,
                    favicon_root_site,
                    direct_visit_count,
                    last_qualifying_visit_time,
                    last_direct_visit_time,
                    decayed_visit_score,
                    decayed_direct_score,
                    score_updated_at,
                    CASE
                        WHEN LOWER(CASE
                            WHEN INSTR(url, '://') > 0 THEN SUBSTR(url, INSTR(url, '://') + 3)
                            ELSE url
                        END) LIKE 'www.%'
                        THEN SUBSTR(CASE
                            WHEN INSTR(url, '://') > 0 THEN SUBSTR(url, INSTR(url, '://') + 3)
                            ELSE url
                        END, 5)
                        ELSE CASE
                            WHEN INSTR(url, '://') > 0 THEN SUBSTR(url, INSTR(url, '://') + 3)
                            ELSE url
                        END
                    END AS searchable_url
                FROM History
                WHERE url LIKE 'http://%' OR url LIKE 'https://%' OR url LIKE 'file:%'
            )
            WHERE ((?1 != '' AND SUBSTR(LOWER(searchable_url), 1, LENGTH(?1)) = LOWER(?1))
                OR (?5 != '' AND SUBSTR(LOWER(searchable_url), 1, LENGTH(?5)) = LOWER(?5))
                OR (?6 != '' AND SUBSTR(LOWER(searchable_url), 1, LENGTH(?6)) = LOWER(?6))
                OR (?2 != '' AND INSTR(LOWER(searchable_url), LOWER(?2)) > 0)
                OR (?7 != '' AND INSTR(LOWER(searchable_url), LOWER(?7)) > 0)
                OR (?8 != '' AND INSTR(LOWER(searchable_url), LOWER(?8)) > 0)
                OR (?3 != '' AND INSTR(LOWER(title), LOWER(?3)) > 0))
            ORDER BY
                match_rank,
                direct_visit_count DESC,
                decayed_direct_score DESC,
                decayed_visit_score DESC,
                visit_count DESC,
                last_visited_time DESC,
                url ASC
            LIMIT ?4
        ) AS h
        LEFT JOIN Favicons AS f ON f.hash = h.favicon_hash
        ORDER BY
            h.match_rank,
            h.direct_visit_count DESC,
            h.decayed_direct_score DESC,
            h.decayed_visit_score DESC,
            h.visit_count DESC,
            h.last_visited_time DESC,
            h.url ASC;
    )#"sv));
    statements.list_entries = TRY(database.prepare_statement(R"#(
        SELECT
            h.url,
            h.title,
            h.visit_count,
            h.last_visited_time,
            f.png_data,
            h.direct_visit_count,
            h.last_qualifying_visit_time,
            h.last_direct_visit_time,
            h.decayed_visit_score,
            h.decayed_direct_score,
            h.score_updated_at,
            COALESCE(h.favicon_root_site, '')
        FROM (
            SELECT
                url,
                title,
                visit_count,
                last_visited_time,
                favicon_hash,
                favicon_root_site,
                direct_visit_count,
                last_qualifying_visit_time,
                last_direct_visit_time,
                decayed_visit_score,
                decayed_direct_score,
                score_updated_at
            FROM (
                SELECT
                    url,
                    title,
                    visit_count,
                    last_visited_time,
                    favicon_hash,
                    favicon_root_site,
                    direct_visit_count,
                    last_qualifying_visit_time,
                    last_direct_visit_time,
                    decayed_visit_score,
                    decayed_direct_score,
                    score_updated_at,
                    CASE
                        WHEN LOWER(CASE
                            WHEN INSTR(url, '://') > 0 THEN SUBSTR(url, INSTR(url, '://') + 3)
                            ELSE url
                        END) LIKE 'www.%'
                        THEN SUBSTR(CASE
                            WHEN INSTR(url, '://') > 0 THEN SUBSTR(url, INSTR(url, '://') + 3)
                            ELSE url
                        END, 5)
                        ELSE CASE
                            WHEN INSTR(url, '://') > 0 THEN SUBSTR(url, INSTR(url, '://') + 3)
                            ELSE url
                        END
                    END AS searchable_url
                FROM History
                WHERE (url LIKE 'http://%' OR url LIKE 'https://%' OR url LIKE 'file:%')
                    AND last_visited_time >= ?5 AND last_visited_time <= ?6
            )
            WHERE NOT EXISTS (
                    SELECT 1 FROM json_each(?8) AS w
                    WHERE INSTR(LOWER(title), LOWER(w.value)) = 0 AND INSTR(LOWER(url), LOWER(w.value)) = 0)
                AND ((?1 = '' AND ?2 = '')
                OR (?1 != '' AND INSTR(LOWER(title), LOWER(?1)) > 0)
                OR (?2 != '' AND INSTR(LOWER(searchable_url), LOWER(?2)) > 0))
            ORDER BY last_visited_time DESC, url ASC
            LIMIT ?3 OFFSET ?4
        ) AS h
        LEFT JOIN Favicons AS f ON ?7 AND f.hash = h.favicon_hash
        ORDER BY h.last_visited_time DESC, h.url ASC;
    )#"sv));
    constexpr auto most_visited_pages = R"#(
        SELECT url FROM History
        WHERE visit_count > 0 AND direct_visit_count >= 0 AND (url LIKE 'http://%' OR url LIKE 'https://%')
        ORDER BY visit_count DESC, last_visited_time DESC, url ASC
    )#"sv;
    statements.most_visited_candidates = TRY(database.prepare_statement(TRY(String::formatted("{} LIMIT ?;", most_visited_pages))));
    statements.most_visited_pages = TRY(database.prepare_statement(most_visited_pages));
    statements.referenced_favicon_hashes = TRY(database.prepare_statement(R"#(
        SELECT DISTINCT favicon_hash
        FROM History
        WHERE favicon_hash IS NOT NULL;
    )#"sv));
    statements.delete_entry = TRY(database.prepare_statement("DELETE FROM History WHERE url = ? RETURNING 1;"sv));
    statements.delete_entries_accessed_since = TRY(database.prepare_statement("DELETE FROM History WHERE last_visited_time >= ?;"sv));
    statements.all_urls = TRY(database.prepare_statement("SELECT url FROM History;"sv));
    statements.upsert_omnibox_engagement = TRY(database.prepare_statement(R"#(
        INSERT INTO OmniboxEngagements (
            normalized_input,
            destination_kind,
            destination_key,
            destination,
            explicit_use_count,
            default_use_count,
            last_used_time
        )
        VALUES (?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(normalized_input, destination_kind, destination_key) DO UPDATE SET
            destination = excluded.destination,
            explicit_use_count = OmniboxEngagements.explicit_use_count + excluded.explicit_use_count,
            default_use_count = OmniboxEngagements.default_use_count + excluded.default_use_count,
            last_used_time = MAX(OmniboxEngagements.last_used_time, excluded.last_used_time);
    )#"sv));
    statements.search_omnibox_engagements = TRY(database.prepare_statement(R"#(
        SELECT
            normalized_input,
            destination_kind,
            destination,
            explicit_use_count,
            default_use_count,
            last_used_time
        FROM OmniboxEngagements
        WHERE (?1 != ''
                AND destination_kind = 0
                AND SUBSTR(normalized_input, 1, LENGTH(?1)) = ?1)
            OR (?2 != ''
                AND destination_kind = 1
                AND SUBSTR(normalized_input, 1, LENGTH(?2)) = ?2)
        ORDER BY
            (2 * explicit_use_count + default_use_count) DESC,
            last_used_time DESC,
            normalized_input ASC,
            destination_key ASC
        LIMIT ?3;
    )#"sv));
    statements.omnibox_url_destination_keys = TRY(database.prepare_statement(
        "SELECT DISTINCT destination_key FROM OmniboxEngagements WHERE destination_kind = 0;"sv));
    statements.delete_omnibox_engagements_for_url = TRY(database.prepare_statement(R"#(
        DELETE FROM OmniboxEngagements
        WHERE destination_kind = 0
          AND (destination_key = ?1 OR substr(destination_key, 1, length(?1) + 1) = ?1 || '#');
    )#"sv));
    statements.delete_omnibox_engagements_used_since = TRY(database.prepare_statement(R"#(
        DELETE FROM OmniboxEngagements
        WHERE last_used_time >= ?;
    )#"sv));

    return adopt_own(*new HistoryStore { adopt_own<StorageImpl>(*new PersistedStorage { database, move(statements) }) });
}

NonnullOwnPtr<HistoryStore> HistoryStore::create(Optional<FaviconStore&> favicon_store)
{
    dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Opening transient history store");
    return adopt_own(*new HistoryStore { adopt_own<StorageImpl>(*new TransientStorage { favicon_store }) });
}

NonnullOwnPtr<HistoryStore> HistoryStore::create_disabled()
{
    dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Opening disabled history store");
    return adopt_own(*new HistoryStore { adopt_own<StorageImpl>(*new TransientStorage {}), true });
}

HistoryStore::HistoryStore(NonnullOwnPtr<StorageImpl>&& storage, bool is_disabled)
    : m_storage(move(storage))
    , m_is_disabled(is_disabled)
{
}

HistoryStore::~HistoryStore() = default;

static bool transition_updates_general_score(HistoryVisitTransition transition)
{
    return transition == HistoryVisitTransition::Omnibox
        || transition == HistoryVisitTransition::Link
        || transition == HistoryVisitTransition::Other;
}

static double score_after_event(double score, UnixDateTime score_updated_at, UnixDateTime event_time, double half_life_in_days)
{
    auto elapsed_seconds = static_cast<double>(event_time.seconds_since_epoch()) - static_cast<double>(score_updated_at.seconds_since_epoch());
    if (elapsed_seconds >= 0) {
        auto decay = AK::pow(0.5, elapsed_seconds / (half_life_in_days * 86'400.0));
        return score * decay + 1.0;
    }

    auto event_age = -elapsed_seconds / (half_life_in_days * 86'400.0);
    return score + AK::pow(0.5, event_age);
}

static HistoryStore::RecordedVisit entry_after_visit(Optional<HistoryEntry> existing_entry, String const& url, Optional<String> const& title, UnixDateTime visited_at, HistoryVisitTransition transition)
{
    auto entry = existing_entry.value_or(HistoryEntry {
        .url = url,
        .title = {},
        .favicon_png = {},
        .last_visited_time = visited_at,
        .last_qualifying_visit_time = {},
        .last_direct_visit_time = {},
        .score_updated_at = {},
    });

    bool title_changed = false;
    if (title.has_value() && !title->is_empty()) {
        title_changed = existing_entry.has_value() && entry.title != title;
        entry.title = title;
    }
    VERIFY(entry.visit_count != NumericLimits<i64>::max());
    ++entry.visit_count;
    entry.last_visited_time = max(entry.last_visited_time, visited_at);

    if (transition_updates_general_score(transition)) {
        entry.decayed_visit_score = score_after_event(entry.decayed_visit_score, entry.score_updated_at, visited_at, 30.0);
        entry.last_qualifying_visit_time = max(entry.last_qualifying_visit_time, visited_at);

        if (transition == HistoryVisitTransition::Omnibox) {
            VERIFY(entry.direct_visit_count != NumericLimits<i64>::max());
            ++entry.direct_visit_count;
            entry.decayed_direct_score = score_after_event(entry.decayed_direct_score, entry.score_updated_at, visited_at, 60.0);
            entry.last_direct_visit_time = max(entry.last_direct_visit_time, visited_at);
        }

        entry.score_updated_at = max(entry.score_updated_at, visited_at);
    }

    return { move(entry), title_changed };
}

HistoryStore::RecordedVisit HistoryStore::record_visit(URL::URL const& url, Optional<String> title, UnixDateTime visited_at, HistoryVisitTransition transition)
{
    if (m_is_disabled)
        return {};

    auto normalized_url = normalize_url_for_history(url);
    if (!normalized_url.has_value())
        return {};

    dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Recording visit in {} store: url='{}' title='{}' visited_at={}",
        m_storage->name(),
        *normalized_url,
        title.has_value() ? title->bytes_as_string_view() : "<none>"sv,
        visited_at.seconds_since_epoch());

    return m_storage->record_visit(*normalized_url, title, visited_at, transition);
}

Optional<String> HistoryStore::update_title(URL::URL const& url, String const& title)
{
    if (m_is_disabled)
        return {};

    if (title.is_empty()) {
        dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Ignoring empty history title update for {}", url);
        return {};
    }

    auto normalized_url = normalize_url_for_history(url);
    if (!normalized_url.has_value())
        return {};

    dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Updating history title in {} store: url='{}' title='{}'",
        m_storage->name(),
        *normalized_url,
        title);

    if (!m_storage->update_title(*normalized_url, title))
        return {};
    return normalized_url;
}

void HistoryStore::update_favicon(URL::URL const& url, String const& favicon_hash, bool is_root_favicon)
{
    if (favicon_hash.is_empty()) {
        dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Ignoring empty history favicon update for {}", url);
        return;
    }

    auto normalized_url = normalize_url_for_history(url);
    if (!normalized_url.has_value())
        return;

    dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Updating history favicon in {} store: url='{}' favicon_hash='{}'",
        m_storage->name(),
        *normalized_url,
        favicon_hash);

    m_storage->update_favicon(*normalized_url, favicon_hash, is_root_favicon ? favicon_site_key(url) : OptionalNone {});
}

Optional<HistoryEntry> HistoryStore::entry_for_url(URL::URL const& url)
{
    if (m_is_disabled)
        return {};

    auto normalized_url = normalize_url_for_history(url);
    if (!normalized_url.has_value())
        return {};

    auto entry = m_storage->entry_for_url(*normalized_url);

    if (entry.has_value()) {
        dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Found history entry for '{}': title='{}' visits={} last_visited={} has_favicon={}",
            entry->url,
            entry->title.has_value() ? entry->title->bytes_as_string_view() : "<none>"sv,
            entry->visit_count,
            entry->last_visited_time.seconds_since_epoch(),
            entry->favicon_png.has_value());
    } else {
        dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] No history entry found for '{}'", *normalized_url);
    }

    return entry;
}

Vector<HistoryEntry> HistoryStore::autocomplete_entries(StringView query, size_t limit)
{
    if (m_is_disabled)
        return {};

    auto trimmed_query = query.trim_whitespace();
    if (trimmed_query.is_empty()) {
        dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] History autocomplete query is empty after trimming");
        return {};
    }

    auto title_query = autocomplete_title_query(trimmed_query);
    auto url_query = autocomplete_url_query(trimmed_query);

    auto matches_within_urls = !autocomplete_url_contains_query(url_query).is_empty();

    auto hostname = !trimmed_query.is_ascii() ? single_label_hostname(trimmed_query) : Optional<String> {};
    if (hostname.has_value())
        url_query = *hostname;

    Vector<String, MAXIMUM_URL_QUERY_FORMS> url_queries;
    auto add_url_query = [&](StringView query) {
        if (!query.is_empty() && !any_of(url_queries, [&](auto const& url_query) { return url_query == query; }))
            url_queries.append(MUST(String::from_utf8(query)));
    };
    add_url_query(url_query);
    for (auto const& serialized_form : serialized_forms_of_address_text(trimmed_query))
        add_url_query(autocomplete_url_query(serialized_form));

    auto url_contains_queries = matches_within_urls ? url_queries.span() : ReadonlySpan<String> {};
    auto entries = m_storage->autocomplete_entries(title_query, url_queries, url_contains_queries, limit);

    dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] {} history autocomplete suggestions for '{}' (title_query='{}', url_query='{}', limit={}): {}",
        m_storage->name(),
        trimmed_query,
        title_query,
        url_query,
        limit,
        log_history_entries(entries));

    return entries;
}

// Group the two schemes and different ports of a host together. Subdomains can be
// different sites, so keep them distinct (apart from the conventional www prefix).
struct HistoryStore::MostVisitedPages {
    bool accepts(String const& url)
    {
        auto parsed = URL::Parser::basic_parse(url);
        if (!parsed.has_value() || !parsed->scheme().is_one_of("http"sv, "https"sv) || parsed->includes_credentials())
            return false;
        if (!one_per_domain)
            return true;
        auto host = parsed->serialized_host();
        if (host.starts_with("www."sv))
            host = host.substring_view(4);
        return hosts.set(MUST(String::from_utf8(host))) == HashSetResult::InsertedNewEntry;
    }

    void append(HistoryEntry entry)
    {
        if (entry.favicon_png.has_value()) {
            if (!with_favicons || entry.favicon_png->size() > remaining_favicon_bytes)
                entry.favicon_png.clear();
            else
                remaining_favicon_bytes -= entry.favicon_png->size();
        }
        entries.append(move(entry));
    }

    size_t limit;
    bool one_per_domain;
    bool with_favicons;
    size_t remaining_favicon_bytes { 4 * MiB };
    HashTable<String> hosts {};
    Vector<HistoryEntry> entries {};
};

ErrorOr<Vector<HistoryEntry>> HistoryStore::most_visited_pages(size_t limit, bool one_per_domain, bool with_favicons)
{
    if (m_is_disabled || limit == 0)
        return Vector<HistoryEntry> {};
    MostVisitedPages pages { .limit = limit, .one_per_domain = one_per_domain, .with_favicons = with_favicons };
    TRY(m_storage->find_most_visited_pages(pages));
    return move(pages.entries);
}

Vector<HistoryEntry> HistoryStore::list_entries(StringView query, size_t offset, size_t limit, HistoryListRange const& range)
{
    auto entries = try_list_entries(query, offset, limit, range);
    if (entries.is_error()) {
        dbgln("Failed to list history entries: {}", entries.error());
        return {};
    }
    return entries.release_value();
}

ErrorOr<Vector<HistoryEntry>> HistoryStore::try_list_entries(StringView query, size_t offset, size_t limit, HistoryListRange const& range)
{
    if (m_is_disabled || limit == 0)
        return Vector<HistoryEntry> {};

    auto title_query = query.trim_whitespace();
    auto url_query = autocomplete_url_query(title_query);
    Vector<String> words;
    if (range.match_each_word) {
        title_query.for_each_split_view(' ', SplitBehavior::Nothing, [&](StringView word) {
            if (words.size() < max_history_query_words)
                words.append(MUST(String::from_utf8(word)));
        });
        title_query = {};
        url_query = {};
    }

    auto entries = TRY(m_storage->list_entries(title_query, url_query, offset, limit, range, words));

    dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] {} history page entries for '{}' (title_query='{}', url_query='{}', offset={}, limit={}): {}",
        m_storage->name(),
        title_query,
        title_query,
        url_query,
        offset,
        limit,
        log_history_entries(entries));

    return entries;
}

Vector<String> HistoryStore::referenced_favicon_hashes()
{
    return m_storage->referenced_favicon_hashes();
}

void HistoryStore::record_omnibox_engagement(OmniboxEngagement const& engagement, UnixDateTime used_at)
{
    if (m_is_disabled || engagement.input.is_empty() || engagement.destination.is_empty())
        return;
    m_storage->record_omnibox_engagement(engagement, used_at);
}

Vector<StoredOmniboxEngagement> HistoryStore::omnibox_engagements(StringView input, size_t limit)
{
    if (m_is_disabled || input.is_empty() || limit == 0)
        return {};
    return m_storage->omnibox_engagements(
        normalize_omnibox_input(input, OmniboxDestinationKind::URL),
        normalize_omnibox_input(input, OmniboxDestinationKind::Search),
        limit);
}

HistoryStore::Removal HistoryStore::remove_entry_for_url(URL::URL const& url, RemoveHistoryEntryEngagements remove_engagements)
{
    if (m_is_disabled)
        return Removal::Missing;

    auto normalized_url = normalize_url_for_history(url);
    if (!normalized_url.has_value())
        return Removal::Missing;

    dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Removing history entry for '{}'", *normalized_url);
    return m_storage->remove_entry_for_url(*normalized_url, remove_engagements);
}

static Optional<String> site_key_for_history_entry(URL::URL const& url)
{
    if (!url.host().has_value() || url.host()->is_empty_host())
        return {};

    if (auto registrable_domain = url.host()->registrable_domain(); registrable_domain.has_value())
        return registrable_domain.release_value();

    return MUST(String::from_utf8(url.serialized_host()));
}

static bool history_entry_matches_site_key(StringView entry_url, StringView site_key)
{
    auto parsed_url = URL::Parser::basic_parse(entry_url);
    if (!parsed_url.has_value())
        return false;

    auto const& host = parsed_url->host();
    if (!host.has_value() || host->is_empty_host())
        return false;

    auto serialized_host_view = parsed_url->serialized_host();
    if (serialized_host_view.equals_ignoring_ascii_case(site_key))
        return true;

    return serialized_host_view.length() > site_key.length()
        && serialized_host_view.ends_with(site_key, CaseSensitivity::CaseInsensitive)
        && serialized_host_view[serialized_host_view.length() - site_key.length() - 1] == '.';
}

static bool engagement_matches_normalized_url(auto const& engagement, String const& url)
{
    if (engagement.destination_kind != OmniboxDestinationKind::URL)
        return false;
    auto destination = normalize_omnibox_destination(engagement.destination, engagement.destination_kind);
    return destination == url
        || (destination.bytes_as_string_view().starts_with(url) && destination.bytes_as_string_view()[url.bytes_as_string_view().length()] == '#');
}

bool HistoryStore::engagement_matches_url(OmniboxEngagement const& engagement, URL::URL const& url)
{
    auto normalized_url = normalize_url_for_history(url);
    return normalized_url.has_value() && engagement_matches_normalized_url(engagement, *normalized_url);
}

bool HistoryStore::engagement_matches_site(OmniboxEngagement const& engagement, URL::URL const& url)
{
    if (engagement.destination_kind != OmniboxDestinationKind::URL)
        return false;
    auto site_key = site_key_for_history_entry(url);
    if (!site_key.has_value())
        return engagement_matches_url(engagement, url);
    return history_entry_matches_site_key(normalize_omnibox_destination(engagement.destination, engagement.destination_kind), *site_key);
}

ErrorOr<Vector<String>> HistoryStore::remove_entries_for_same_site(URL::URL const& url)
{
    if (m_is_disabled)
        return Vector<String> {};

    auto site_key = site_key_for_history_entry(url);
    if (!site_key.has_value()) {
        auto normalized_url = normalize_url_for_history(url);
        if (!normalized_url.has_value() || !m_storage->entry_for_url(*normalized_url).has_value())
            return Vector<String> {};
        auto removal = remove_entry_for_url(url, RemoveHistoryEntryEngagements::Yes);
        if (removal == Removal::Failed)
            return Error::from_string_literal("Could not remove history entry");
        if (removal == Removal::Missing)
            return Vector<String> {};
        return Vector<String> { normalized_url.release_value() };
    }

    dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Removing history entries for site '{}'", *site_key);
    return m_storage->remove_entries_for_same_site(*site_key);
}

bool HistoryStore::remove_entries_accessed_since(UnixDateTime since)
{
    if (m_is_disabled)
        return true;

    dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Removing {} history entries accessed since {}",
        m_storage->name(),
        since.seconds_since_epoch());
    return m_storage->remove_entries_accessed_since(since);
}

HistoryStore::RecordedVisit HistoryStore::TransientStorage::record_visit(String const& url, Optional<String> const& title, UnixDateTime visited_at, HistoryVisitTransition transition)
{
    Optional<HistoryEntry> existing_entry;
    if (auto entry = m_entries.get(url); entry.has_value())
        existing_entry = *entry;
    auto visit = entry_after_visit(move(existing_entry), url, title, visited_at, transition);
    m_entries.set(url, *visit.entry);
    return visit;
}

bool HistoryStore::TransientStorage::update_title(String const& url, String const& title)
{
    auto entry = m_entries.find(url);
    if (entry == m_entries.end() || entry->value.title == title)
        return false;

    entry->value.title = title;
    return true;
}

void HistoryStore::TransientStorage::update_favicon(String const& url, String const& favicon_hash, Optional<String> root_site)
{
    if (!m_favicon_store.has_value())
        return;

    auto entry = m_entries.find(url);
    if (entry == m_entries.end())
        return;

    entry->value.favicon_png = m_favicon_store->favicon_png(favicon_hash);
    entry->value.favicon_root_site = move(root_site);
}

Optional<ByteBuffer> HistoryStore::root_favicon_for_url(URL::URL const& url)
{
    if (m_is_disabled)
        return {};

    if (auto site = favicon_site_key(url); site.has_value())
        return m_storage->root_favicon_for_site(*site);
    return {};
}

Optional<ByteBuffer> HistoryStore::favicon_for_origin(URL::URL const& url)
{
    if (m_is_disabled || !url.scheme().is_one_of("http"sv, "https"sv))
        return {};

    // NB: History keeps a URL as it serializes, which begins with the serialization of its origin and a slash.
    auto origin = url.origin();
    if (origin.is_opaque())
        return {};
    return m_storage->favicon_for_urls_starting_with(MUST(String::formatted("{}/", origin.serialize())));
}

Optional<HistoryEntry> HistoryStore::TransientStorage::entry_for_url(String const& url)
{
    auto entry = m_entries.get(url);
    if (!entry.has_value())
        return {};

    return *entry;
}

Optional<ByteBuffer> HistoryStore::TransientStorage::root_favicon_for_site(String const& site)
{
    HistoryEntry const* last_visited = nullptr;
    for (auto const& entry : m_entries) {
        if (entry.value.favicon_root_site != site || !entry.value.favicon_png.has_value())
            continue;
        if (!last_visited || entry.value.last_visited_time > last_visited->last_visited_time
            || (entry.value.last_visited_time == last_visited->last_visited_time && entry.key < last_visited->url))
            last_visited = &entry.value;
    }
    if (!last_visited)
        return {};
    return last_visited->favicon_png;
}

Optional<ByteBuffer> HistoryStore::TransientStorage::favicon_for_urls_starting_with(String const& prefix)
{
    HistoryEntry const* last_visited = nullptr;
    for (auto const& entry : m_entries) {
        if (!entry.value.favicon_png.has_value() || !entry.key.starts_with_bytes(prefix))
            continue;
        if (!last_visited || entry.value.last_visited_time > last_visited->last_visited_time)
            last_visited = &entry.value;
    }
    if (!last_visited)
        return {};
    return last_visited->favicon_png;
}

Vector<HistoryEntry> HistoryStore::TransientStorage::autocomplete_entries(StringView title_query, ReadonlySpan<String> url_prefix_queries, ReadonlySpan<String> url_contains_queries, size_t limit)
{
    Vector<HistoryEntry const*> matches;

    for (auto const& entry : m_entries) {
        if (matches_query(entry.value, title_query, url_prefix_queries, url_contains_queries))
            matches.append(&entry.value);
    }

    sort_matching_entries(matches, title_query, url_prefix_queries);

    Vector<HistoryEntry> entries;
    entries.ensure_capacity(min(limit, matches.size()));

    for (size_t i = 0; i < matches.size() && i < limit; ++i)
        entries.unchecked_append(*matches[i]);

    return entries;
}

static bool matches_history_page_query(HistoryEntry const& entry, StringView title_query, StringView url_query)
{
    if (title_query.is_empty() && url_query.is_empty())
        return true;

    auto searchable_url = autocomplete_searchable_url(entry.url.bytes_as_string_view());
    if (!url_query.is_empty() && searchable_url.contains(url_query, CaseSensitivity::CaseInsensitive))
        return true;

    return !title_query.is_empty()
        && entry.title.has_value()
        && entry.title->contains(title_query, CaseSensitivity::CaseInsensitive);
}

static void sort_entries_for_history_page(Vector<HistoryEntry const*>& matches)
{
    quick_sort(matches, [](auto const* left, auto const* right) {
        if (left->last_visited_time != right->last_visited_time)
            return left->last_visited_time > right->last_visited_time;
        return left->url < right->url;
    });
}

ErrorOr<Vector<HistoryEntry>> HistoryStore::TransientStorage::list_entries(StringView title_query, StringView url_query, size_t offset, size_t limit, HistoryListRange const& range, ReadonlySpan<String> words)
{
    Vector<HistoryEntry const*> matches;

    for (auto const& entry : m_entries) {
        if (entry.value.last_visited_time < range.visited_since || entry.value.last_visited_time > range.visited_until)
            continue;
        auto has_each_word = all_of(words, [&](String const& word) {
            return entry.value.url.contains(word, CaseSensitivity::CaseInsensitive)
                || (entry.value.title.has_value() && entry.value.title->contains(word, CaseSensitivity::CaseInsensitive));
        });
        if (!has_each_word)
            continue;
        if (matches_history_page_query(entry.value, title_query, url_query))
            matches.append(&entry.value);
    }

    sort_entries_for_history_page(matches);

    Vector<HistoryEntry> entries;
    if (offset >= matches.size())
        return entries;

    auto end = min(matches.size(), offset + limit);
    entries.ensure_capacity(end - offset);

    for (size_t i = offset; i < end; ++i) {
        entries.unchecked_append(*matches[i]);
        if (!range.with_favicons)
            entries.last().favicon_png.clear();
    }

    return entries;
}

ErrorOr<void> HistoryStore::TransientStorage::find_most_visited_pages(MostVisitedPages& pages)
{
    Vector<HistoryEntry const*> candidates;
    for (auto const& entry : m_entries) {
        if (entry.value.visit_count > 0)
            candidates.append(&entry.value);
    }
    quick_sort(candidates, [](auto const* left, auto const* right) {
        if (left->visit_count != right->visit_count)
            return left->visit_count > right->visit_count;
        if (left->last_visited_time != right->last_visited_time)
            return left->last_visited_time > right->last_visited_time;
        return left->url < right->url;
    });

    for (auto const* entry : candidates) {
        if (pages.accepts(entry->url))
            pages.append(*entry);
        if (pages.entries.size() == pages.limit)
            break;
    }
    return {};
}

void HistoryStore::TransientStorage::record_omnibox_engagement(OmniboxEngagement const& engagement, UnixDateTime used_at)
{
    auto normalized_input = normalize_omnibox_input(engagement.input, engagement.destination_kind);
    auto destination = normalize_omnibox_destination(engagement.destination, engagement.destination_kind);
    if (normalized_input.is_empty() || destination.is_empty())
        return;

    auto existing = m_omnibox_engagements.find_if([&](auto const& candidate) {
        return candidate.normalized_input == normalized_input
            && candidate.destination_kind == engagement.destination_kind
            && normalize_omnibox_destination(candidate.destination, candidate.destination_kind) == destination;
    });
    if (existing != m_omnibox_engagements.end()) {
        if (engagement.was_explicit) {
            VERIFY(existing->explicit_use_count != NumericLimits<i64>::max());
            ++existing->explicit_use_count;
        } else {
            VERIFY(existing->default_use_count != NumericLimits<i64>::max());
            ++existing->default_use_count;
        }
        existing->destination = move(destination);
        existing->last_used_time = max(existing->last_used_time, used_at);
        return;
    }

    m_omnibox_engagements.append({
        .normalized_input = move(normalized_input),
        .destination_kind = engagement.destination_kind,
        .destination = move(destination),
        .explicit_use_count = engagement.was_explicit ? 1u : 0u,
        .default_use_count = engagement.was_explicit ? 0u : 1u,
        .last_used_time = used_at,
    });
}

Vector<StoredOmniboxEngagement> HistoryStore::TransientStorage::omnibox_engagements(StringView normalized_url_input, StringView normalized_search_input, size_t limit)
{
    Vector<StoredOmniboxEngagement> results;
    for (auto const& engagement : m_omnibox_engagements) {
        auto normalized_input = engagement.destination_kind == OmniboxDestinationKind::URL
            ? normalized_url_input
            : normalized_search_input;
        if (!normalized_input.is_empty() && engagement.normalized_input.starts_with_bytes(normalized_input))
            results.append(engagement);
    }

    quick_sort(results, [](auto const& left, auto const& right) {
        auto left_weight = 2.0 * static_cast<double>(left.explicit_use_count) + static_cast<double>(left.default_use_count);
        auto right_weight = 2.0 * static_cast<double>(right.explicit_use_count) + static_cast<double>(right.default_use_count);
        if (left_weight != right_weight)
            return left_weight > right_weight;
        if (left.last_used_time != right.last_used_time)
            return left.last_used_time > right.last_used_time;
        if (left.normalized_input != right.normalized_input)
            return left.normalized_input < right.normalized_input;
        return left.destination < right.destination;
    });
    if (results.size() > limit)
        results.resize(limit);
    return results;
}

HistoryStore::Removal HistoryStore::TransientStorage::remove_entry_for_url(String const& url, RemoveHistoryEntryEngagements remove_engagements)
{
    auto result = m_entries.remove(url) ? Removal::Removed : Removal::Missing;
    if (remove_engagements == RemoveHistoryEntryEngagements::No)
        return result;
    m_omnibox_engagements.remove_all_matching([&](auto const& engagement) {
        return engagement_matches_normalized_url(engagement, url);
    });
    return result;
}

ErrorOr<Vector<String>> HistoryStore::TransientStorage::remove_entries_for_same_site(StringView site_key)
{
    Vector<String> removed_urls;
    m_entries.remove_all_matching([&](auto const& url, auto const& entry) {
        if (!history_entry_matches_site_key(entry.url, site_key))
            return false;
        removed_urls.append(url);
        return true;
    });
    m_omnibox_engagements.remove_all_matching([&](auto const& engagement) {
        return engagement.destination_kind == OmniboxDestinationKind::URL
            && history_entry_matches_site_key(engagement.destination, site_key);
    });
    return removed_urls;
}

bool HistoryStore::TransientStorage::remove_entries_accessed_since(UnixDateTime since)
{
    m_entries.remove_all_matching([&](auto const&, auto const& entry) {
        return entry.last_visited_time >= since;
    });
    m_omnibox_engagements.remove_all_matching([&](auto const& engagement) {
        return engagement.last_used_time >= since;
    });
    return true;
}

// NB: The stores of the UI thread and of the autocomplete thread share it.
static Atomic<bool> s_has_warned_of_write_failure { false };

HistoryStore::PersistedStorage::PersistedStorage(Database::Database& database, Statements&& statements)
    : m_database(database)
    , m_statements(move(statements))
{
}

HistoryStore::PersistedStorage::~PersistedStorage() = default;

HistoryStore::RecordedVisit HistoryStore::PersistedStorage::record_visit(String const& url, Optional<String> const& title, UnixDateTime visited_at, HistoryVisitTransition transition)
{
    auto previous_entry = read_entry(url, true);
    if (previous_entry.is_error()) {
        warn_of_store_write_failure("history"sv, s_has_warned_of_write_failure, previous_entry.release_error());
        return {};
    }

    auto visit = entry_after_visit(previous_entry.release_value(), url, title, visited_at, transition);
    auto const& entry = *visit.entry;
    auto result = m_database->try_execute_statement(
        m_statements.upsert_entry,
        {},
        url,
        title.value_or(String {}),
        entry.visit_count,
        entry.last_visited_time,
        entry.direct_visit_count,
        entry.last_qualifying_visit_time,
        entry.last_direct_visit_time,
        entry.decayed_visit_score,
        entry.decayed_direct_score,
        entry.score_updated_at);
    warn_of_store_write_failure("history"sv, s_has_warned_of_write_failure, result);
    if (result.is_error())
        return {};
    return visit;
}

bool HistoryStore::PersistedStorage::update_title(String const& url, String const& title)
{
    bool changed = false;
    auto result = m_database->try_execute_statement(
        m_statements.update_title,
        [&](auto) -> ErrorOr<void> {
            changed = true;
            return {};
        },
        title, url);
    warn_of_store_write_failure("history"sv, s_has_warned_of_write_failure, result);
    return !result.is_error() && changed;
}

void HistoryStore::PersistedStorage::update_favicon(String const& url, String const& favicon_hash, Optional<String> root_site)
{
    auto result = m_database->try_execute_statement(
        m_statements.update_favicon,
        {},
        favicon_hash,
        root_site,
        url);
    warn_of_store_write_failure("history"sv, s_has_warned_of_write_failure, result);
}

Optional<ByteBuffer> HistoryStore::PersistedStorage::root_favicon_for_site(String const& site)
{
    Optional<ByteBuffer> favicon_png;
    m_database->execute_statement(
        m_statements.get_root_favicon,
        [&](auto statement_id) -> ErrorOr<void> {
            if (auto png = m_database->result_column<ByteBuffer>(statement_id, 0); !png.is_empty())
                favicon_png = move(png);
            return {};
        },
        site);
    return favicon_png;
}

Optional<ByteBuffer> HistoryStore::PersistedStorage::favicon_for_urls_starting_with(String const& prefix)
{
    auto prefix_view = prefix.bytes_as_string_view();
    VERIFY(prefix_view.ends_with('/'));

    // NB: Every URL that starts with the prefix sorts between the prefix and the prefix with its slash replaced by the
    //     character after the slash, so the lookup uses the index on the URLs.
    auto end_of_range = MUST(String::formatted("{}{}", prefix_view.substring_view(0, prefix_view.length() - 1), static_cast<char>('/' + 1)));

    Optional<ByteBuffer> favicon_png;
    m_database->execute_statement(
        m_statements.get_favicon_for_urls_in_range,
        [&](auto statement_id) -> ErrorOr<void> {
            if (auto png = m_database->result_column<ByteBuffer>(statement_id, 0); !png.is_empty())
                favicon_png = move(png);
            return {};
        },
        prefix, end_of_range);
    return favicon_png;
}

Optional<HistoryEntry> HistoryStore::PersistedStorage::entry_for_url(String const& url)
{
    auto entry = read_entry(url, true);
    if (entry.is_error())
        return {};
    return entry.release_value();
}

ErrorOr<Optional<HistoryEntry>> HistoryStore::PersistedStorage::read_entry(String const& url, bool with_favicon)
{
    Optional<HistoryEntry> entry;

    TRY(m_database->try_execute_statement(
        m_statements.get_entry,
        [&](auto statement_id) -> ErrorOr<void> {
            auto title = m_database->result_column<String>(statement_id, 0);
            auto visit_count = m_database->result_column<i64>(statement_id, 1);
            auto favicon_png = m_database->result_column<ByteBuffer>(statement_id, 3);
            auto direct_visit_count = m_database->result_column<i64>(statement_id, 4);
            auto favicon_root_site = m_database->result_column<String>(statement_id, 10);
            if (visit_count < 0 || direct_visit_count < 0)
                return {};

            entry = HistoryEntry {
                .url = url,
                .title = title.is_empty() ? Optional<String> {} : Optional<String> { move(title) },
                .favicon_png = favicon_png.is_empty() ? OptionalNone {} : Optional<ByteBuffer> { move(favicon_png) },
                .visit_count = visit_count,
                .direct_visit_count = direct_visit_count,
                .last_visited_time = m_database->result_column<UnixDateTime>(statement_id, 2),
                .last_qualifying_visit_time = m_database->result_column<UnixDateTime>(statement_id, 5),
                .last_direct_visit_time = m_database->result_column<UnixDateTime>(statement_id, 6),
                .decayed_visit_score = m_database->result_column<double>(statement_id, 7),
                .decayed_direct_score = m_database->result_column<double>(statement_id, 8),
                .score_updated_at = m_database->result_column<UnixDateTime>(statement_id, 9),
                .favicon_root_site = favicon_root_site.is_empty() ? OptionalNone {} : Optional<String> { move(favicon_root_site) },
            };
            return {};
        },
        url, with_favicon));
    return entry;
}

Vector<HistoryEntry> HistoryStore::PersistedStorage::autocomplete_entries(StringView title_query, ReadonlySpan<String> url_prefix_queries, ReadonlySpan<String> url_contains_queries, size_t limit)
{
    Vector<HistoryEntry> entries;
    entries.ensure_capacity(min(limit, DEFAULT_AUTOCOMPLETE_SUGGESTION_LIMIT));
    auto title_query_string = MUST(String::from_utf8(title_query));
    auto query_at = [](ReadonlySpan<String> queries, size_t index) {
        return index < queries.size() ? queries[index] : String {};
    };

    auto outcome = m_database->execute_interruptible_statement(
        m_statements.search_entries,
        [&](auto statement_id) -> ErrorOr<void> {
            auto title = m_database->result_column<String>(statement_id, 1);
            auto visit_count = m_database->result_column<i64>(statement_id, 2);
            auto favicon_png = m_database->result_column<ByteBuffer>(statement_id, 4);
            auto direct_visit_count = m_database->result_column<i64>(statement_id, 5);
            auto favicon_root_site = m_database->result_column<String>(statement_id, 11);
            if (visit_count < 0 || direct_visit_count < 0)
                return {};

            entries.append(HistoryEntry {
                .url = m_database->result_column<String>(statement_id, 0),
                .title = title.is_empty() ? Optional<String> {} : Optional<String> { move(title) },
                .favicon_png = favicon_png.is_empty() ? OptionalNone {} : Optional<ByteBuffer> { move(favicon_png) },
                .visit_count = visit_count,
                .direct_visit_count = direct_visit_count,
                .last_visited_time = m_database->result_column<UnixDateTime>(statement_id, 3),
                .last_qualifying_visit_time = m_database->result_column<UnixDateTime>(statement_id, 6),
                .last_direct_visit_time = m_database->result_column<UnixDateTime>(statement_id, 7),
                .decayed_visit_score = m_database->result_column<double>(statement_id, 8),
                .decayed_direct_score = m_database->result_column<double>(statement_id, 9),
                .score_updated_at = m_database->result_column<UnixDateTime>(statement_id, 10),
                .favicon_root_site = favicon_root_site.is_empty() ? OptionalNone {} : Optional<String> { move(favicon_root_site) },
            });
            return {};
        },
        query_at(url_prefix_queries, 0),
        query_at(url_contains_queries, 0),
        title_query_string,
        static_cast<i64>(limit),
        query_at(url_prefix_queries, 1),
        query_at(url_prefix_queries, 2),
        query_at(url_contains_queries, 1),
        query_at(url_contains_queries, 2));

    if (outcome == Database::Database::StatementExecutionOutcome::Interrupted)
        entries.clear();

    return entries;
}

ErrorOr<Vector<HistoryEntry>> HistoryStore::PersistedStorage::list_entries(StringView title_query, StringView url_query, size_t offset, size_t limit, HistoryListRange const& range, ReadonlySpan<String> words)
{
    Vector<HistoryEntry> entries;
    JsonArray words_json;
    for (auto const& word : words)
        words_json.must_append(word);
    auto title_query_string = MUST(String::from_utf8(title_query));
    auto url_query_string = MUST(String::from_utf8(url_query));

    // AutocompleteService retries an extension search interrupted by a user query.
    TRY(m_database->try_execute_statement(
        m_statements.list_entries,
        [&](auto statement_id) -> ErrorOr<void> {
            auto title = m_database->result_column<String>(statement_id, 1);
            auto visit_count = m_database->result_column<i64>(statement_id, 2);
            auto favicon_png = m_database->result_column<ByteBuffer>(statement_id, 4);
            auto direct_visit_count = m_database->result_column<i64>(statement_id, 5);
            auto favicon_root_site = m_database->result_column<String>(statement_id, 11);
            if (visit_count < 0 || direct_visit_count < 0)
                return {};

            entries.append(HistoryEntry {
                .url = m_database->result_column<String>(statement_id, 0),
                .title = title.is_empty() ? Optional<String> {} : Optional<String> { move(title) },
                .favicon_png = favicon_png.is_empty() ? OptionalNone {} : Optional<ByteBuffer> { move(favicon_png) },
                .visit_count = visit_count,
                .direct_visit_count = direct_visit_count,
                .last_visited_time = m_database->result_column<UnixDateTime>(statement_id, 3),
                .last_qualifying_visit_time = m_database->result_column<UnixDateTime>(statement_id, 6),
                .last_direct_visit_time = m_database->result_column<UnixDateTime>(statement_id, 7),
                .decayed_visit_score = m_database->result_column<double>(statement_id, 8),
                .decayed_direct_score = m_database->result_column<double>(statement_id, 9),
                .score_updated_at = m_database->result_column<UnixDateTime>(statement_id, 10),
                .favicon_root_site = favicon_root_site.is_empty() ? OptionalNone {} : Optional<String> { move(favicon_root_site) },
            });
            return {};
        },
        title_query_string,
        url_query_string,
        static_cast<i64>(limit),
        static_cast<i64>(offset),
        range.visited_since,
        range.visited_until,
        range.with_favicons,
        words_json.serialized()));

    return entries;
}

ErrorOr<void> HistoryStore::PersistedStorage::find_most_visited_pages(MostVisitedPages& pages)
{
    // A small LIMIT lets SQLite keep just the highest-ranked candidates in the common case.
    // If too many of them share a host, scan one ordered result instead of sorting the
    // history again for each successive batch.
    Vector<String> urls;
    size_t examined = 0;
    auto scan = [&](Database::StatementID statement, auto... arguments) {
        return m_database->try_execute_statement(
            statement,
            [&](auto statement_id) -> ErrorOr<void> {
                ++examined;
                if (urls.size() < pages.limit) {
                    auto url = m_database->result_column<String>(statement_id, 0);
                    if (pages.accepts(url))
                        urls.append(move(url));
                }
                return {};
            },
            arguments...);
    };

    auto candidate_limit = pages.limit * 2;
    TRY(scan(m_statements.most_visited_candidates, static_cast<i64>(candidate_limit)));
    if (examined == candidate_limit && urls.size() < pages.limit) {
        // The history can change between statements. Start over with the new ranking.
        urls.clear();
        pages.hosts.clear();
        TRY(scan(m_statements.most_visited_pages));
    }

    for (auto const& url : urls) {
        auto entry = TRY(read_entry(url, pages.with_favicons && pages.remaining_favicon_bytes > 0));
        if (entry.has_value())
            pages.append(entry.release_value());
    }
    return {};
}

Vector<String> HistoryStore::PersistedStorage::referenced_favicon_hashes()
{
    Vector<String> hashes;
    m_database->execute_statement(
        m_statements.referenced_favicon_hashes,
        [&](auto statement_id) -> ErrorOr<void> {
            if (auto hash = m_database->result_column<String>(statement_id, 0); !hash.is_empty())
                hashes.append(move(hash));
            return {};
        });
    return hashes;
}

void HistoryStore::PersistedStorage::record_omnibox_engagement(OmniboxEngagement const& engagement, UnixDateTime used_at)
{
    auto normalized_input = normalize_omnibox_input(engagement.input, engagement.destination_kind);
    auto destination = normalize_omnibox_destination(engagement.destination, engagement.destination_kind);
    if (normalized_input.is_empty() || destination.is_empty())
        return;

    auto result = m_database->try_execute_statement(
        m_statements.upsert_omnibox_engagement,
        {},
        normalized_input,
        static_cast<u8>(engagement.destination_kind),
        destination,
        destination,
        engagement.was_explicit ? 1u : 0u,
        engagement.was_explicit ? 0u : 1u,
        used_at);
    warn_of_store_write_failure("history"sv, s_has_warned_of_write_failure, result);
}

Vector<StoredOmniboxEngagement> HistoryStore::PersistedStorage::omnibox_engagements(StringView normalized_url_input, StringView normalized_search_input, size_t limit)
{
    Vector<StoredOmniboxEngagement> results;
    auto outcome = m_database->execute_interruptible_statement(
        m_statements.search_omnibox_engagements,
        [&](auto statement_id) -> ErrorOr<void> {
            auto explicit_use_count = m_database->result_column<i64>(statement_id, 3);
            auto default_use_count = m_database->result_column<i64>(statement_id, 4);
            if (explicit_use_count < 0 || default_use_count < 0)
                return {};

            results.append({
                .normalized_input = m_database->result_column<String>(statement_id, 0),
                .destination_kind = static_cast<OmniboxDestinationKind>(m_database->result_column<u8>(statement_id, 1)),
                .destination = m_database->result_column<String>(statement_id, 2),
                .explicit_use_count = explicit_use_count,
                .default_use_count = default_use_count,
                .last_used_time = m_database->result_column<UnixDateTime>(statement_id, 5),
            });
            return {};
        },
        MUST(String::from_utf8(normalized_url_input)),
        MUST(String::from_utf8(normalized_search_input)),
        static_cast<i64>(limit));
    if (outcome == Database::Database::StatementExecutionOutcome::Interrupted)
        results.clear();
    return results;
}

HistoryStore::Removal HistoryStore::PersistedStorage::remove_entry_for_url(String const& url, RemoveHistoryEntryEngagements remove_engagements)
{
    auto removal = Removal::Missing;
    auto result = m_database->transaction([&]() -> ErrorOr<void> {
        TRY(m_database->try_execute_statement(
            m_statements.delete_entry,
            [&](auto) -> ErrorOr<void> {
                removal = Removal::Removed;
                return {};
            },
            url));
        if (remove_engagements == RemoveHistoryEntryEngagements::Yes)
            TRY(m_database->try_execute_statement(m_statements.delete_omnibox_engagements_for_url, {}, url));
        return {};
    });
    warn_of_store_delete_failure("history"sv, result);
    return result.is_error() ? Removal::Failed : removal;
}

ErrorOr<Vector<String>> HistoryStore::PersistedStorage::remove_entries_for_same_site(StringView site_key)
{
    Vector<String> urls_to_remove;

    TRY(m_database->transaction([&]() -> ErrorOr<void> {
        TRY(m_database->try_execute_statement(
            m_statements.all_urls,
            [&](auto statement_id) -> ErrorOr<void> {
                auto url = m_database->result_column<String>(statement_id, 0);
                if (history_entry_matches_site_key(url.bytes_as_string_view(), site_key))
                    urls_to_remove.append(move(url));
                return {};
            }));

        // A site may have omnibox choices for URLs with no history entry. Deleting the
        // destination without its fragment also deletes the choices for its fragments.
        HashTable<String> destinations_to_remove;
        TRY(m_database->try_execute_statement(
            m_statements.omnibox_url_destination_keys,
            [&](auto statement_id) -> ErrorOr<void> {
                auto destination = m_database->result_column<String>(statement_id, 0);
                if (!history_entry_matches_site_key(destination.bytes_as_string_view(), site_key))
                    return {};
                if (auto fragment = destination.bytes_as_string_view().find('#'); fragment.has_value())
                    destination = MUST(String::from_utf8(destination.bytes_as_string_view().substring_view(0, *fragment)));
                destinations_to_remove.set(move(destination));
                return {};
            }));

        for (auto const& url : urls_to_remove)
            TRY(m_database->try_execute_statement(m_statements.delete_entry, {}, url));
        for (auto const& destination : destinations_to_remove)
            TRY(m_database->try_execute_statement(m_statements.delete_omnibox_engagements_for_url, {}, destination));
        return {};
    }));
    return urls_to_remove;
}

bool HistoryStore::PersistedStorage::remove_entries_accessed_since(UnixDateTime since)
{
    auto result = m_database->transaction([&]() -> ErrorOr<void> {
        TRY(m_database->try_execute_statement(m_statements.delete_entries_accessed_since, {}, since));
        return m_database->try_execute_statement(m_statements.delete_omnibox_engagements_used_since, {}, since);
    });
    warn_of_store_delete_failure("history"sv, result);
    return !result.is_error();
}

}
