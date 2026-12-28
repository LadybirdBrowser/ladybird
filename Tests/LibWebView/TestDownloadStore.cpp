/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/NumericLimits.h>
#include <LibDatabase/Database.h>
#include <LibFetch/Fetch/Infrastructure/ClientContextSnapshot.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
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
        .credentials = WebView::FFI::DownloadCredentials::Omit,
        .retry_credentials = WebView::FFI::DownloadCredentials::SameOrigin,
        .can_retry = true,
    };
}

static WebView::DownloadRequestContext::Saved example_request_context()
{
    return {
        .is_started_by_page = true,
        .same_site_context = { .status = HTTP::Cookie::SameSiteStatus::CrossSite, .is_safe_method = true },
        .original_same_site_status = HTTP::Cookie::SameSiteStatus::SameSite,
        .has_fixed_same_site_status = true,
        .top_level_site = "https://embedder.example"_utf16,
        .frame_site = "https://example.com"_utf16,
        .is_subframe_document = true,
        .parent_site = "https://parent.example"_utf16,
        .has_cross_site_ancestor = true,
    };
}

static Vector<i64> resumable_ids(WebView::DownloadStore& store)
{
    Vector<i64> ids;
    store.for_each_resumable_download([&](auto const& download, auto const&) { ids.append(download.id); });
    return ids;
}

static void check_only_download(WebView::DownloadStore& store, Function<void(WebView::FFI::DownloadRecord const&)> const& check)
{
    EXPECT_EQ(resumable_ids(store).size(), 1u);
    store.for_each_resumable_download([&](auto const& download, auto const&) { check(download); });
}

TEST_CASE(downloads_round_trip)
{
    auto database = create_database();
    auto store = create_store(database);

    store->save_download(example_download(), example_request_context());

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
        EXPECT(download.credentials == WebView::FFI::DownloadCredentials::Omit);
        EXPECT(download.retry_credentials == WebView::FFI::DownloadCredentials::SameOrigin);
        EXPECT(download.can_retry);
    });
    store->for_each_resumable_download([](auto const&, auto const& request_context) {
        EXPECT(request_context.is_started_by_page);
        EXPECT(request_context.same_site_context.status == HTTP::Cookie::SameSiteStatus::CrossSite);
        EXPECT(!request_context.same_site_context.is_top_level_navigation);
        EXPECT(request_context.same_site_context.is_safe_method);
        EXPECT(request_context.original_same_site_status == HTTP::Cookie::SameSiteStatus::SameSite);
        EXPECT(request_context.has_fixed_same_site_status);
        EXPECT_EQ(request_context.top_level_site, "https://embedder.example"_utf16);
        EXPECT_EQ(request_context.frame_site, "https://example.com"_utf16);
        EXPECT(request_context.is_subframe_document);
        EXPECT_EQ(request_context.parent_site, "https://parent.example"_utf16);
        EXPECT(request_context.has_cross_site_ancestor);
    });
}

TEST_CASE(paths_that_are_not_valid_utf8_round_trip)
{
    auto database = create_database();
    auto store = create_store(database);

    auto download = example_download();
    download.destination = bytes("/home/\xff/Downloads/file-\xfe.bin"sv);
    download.temporary_destination = bytes("/home/\xff/Downloads/file-\xfe.bin.7.abc.download"sv);
    store->save_download(download, example_request_context());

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
    store->save_download(download, example_request_context());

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

    store->save_download(example_download(-1), example_request_context());
    auto negative_size = example_download(1);
    negative_size.total_size = -1;
    store->save_download(negative_size, example_request_context());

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

    store->save_download(example_download(1), example_request_context());
    store->save_download(example_download(2), example_request_context());
    store->save_download(example_download(3), example_request_context());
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

    store->save_download(example_download(), example_request_context());

    auto updated = example_download();
    updated.segments = bytes("[2]"sv);
    updated.created_time = 500;
    updated.can_restart_from_zero = false;
    store->save_download(updated, example_request_context());

    check_only_download(*store, [](WebView::FFI::DownloadRecord const& download) {
        EXPECT_EQ(string(download.segments), "[2]"sv);
        EXPECT_EQ(download.created_time, 500);
        EXPECT(!download.can_restart_from_zero);
    });
}

TEST_CASE(downloads_can_be_removed)
{
    auto database = create_database();
    auto store = create_store(database);

    store->save_download(example_download(1), example_request_context());
    store->save_download(example_download(2), example_request_context());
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

    store->save_download(example_download(4), example_request_context());
    store->save_download(example_download(9), example_request_context());
    EXPECT_EQ(store->maximum_download_id(), 9u);

    store->remove_download(9);
    EXPECT_EQ(store->maximum_download_id(), 4u);
}

TEST_CASE(a_disabled_store_remembers_nothing)
{
    auto store = WebView::DownloadStore::create_disabled();

    store->save_download(example_download(), example_request_context());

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

    store->save_download(example_download(6), example_request_context());
    EXPECT_EQ(resumable_ids(*store), (Vector<i64> { 5, 6 }));
}

TEST_CASE(downloads_recorded_by_older_versions_keep_the_cookies_that_are_known)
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
            updated_time INTEGER NOT NULL,
            can_restart_from_zero INTEGER NOT NULL DEFAULT 0,
            may_replace_destination INTEGER NOT NULL DEFAULT 0,
            same_site INTEGER NOT NULL DEFAULT 1,
            top_level_navigation INTEGER NOT NULL DEFAULT 0,
            safe_method INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL);
        INSERT INTO SchemaVersions (store, version) VALUES ('Downloads', 4);
        INSERT INTO Downloads VALUES (1, 'https://example.com/a', 'https://example.com/a', '/tmp/a', '/tmp/a.download', 1, '', '', '[]', 0, 0, 1, 0, 1, 0, 1);
        INSERT INTO Downloads VALUES (2, 'https://example.com/a', 'https://example.com/a', '/tmp/a', '/tmp/a.download', 1, '', '', '[]', 0, 0, 1, 0, 1, 1, 1);
        INSERT INTO Downloads VALUES (3, 'https://example.com/a', 'https://example.com/a', '/tmp/a', '/tmp/a.download', 1, '', '', '[]', 0, 0, 1, 0, 0, 0, 1);
        INSERT INTO Downloads VALUES (4, 'https://other.example/a', 'https://example.com/a', '/tmp/a', '/tmp/a.download', 1, '', '', '[]', 0, 0, 1, 0, 1, 1, 1);
        INSERT INTO Downloads VALUES (5, 'https://example.com/a', 'https://example.com/a', '/tmp/a', '/tmp/a.download', 1, '', '', '[]', 0, 0, 1, 0, 1, 0, 0);
        INSERT INTO Downloads VALUES (6, 'https://other.example/a', 'https://example.com/a', '/tmp/a', '/tmp/a.download', 1, '', '', '[]', 0, 0, 1, 0, 1, 0, 1);
        INSERT INTO Downloads VALUES (7, 'https://example.com/a', 'https://example.com/a', '/tmp/a', '/tmp/a.download', 1, '', '', '[]', 0, 0, 0, 0, 1, 0, 0);
        INSERT INTO Downloads VALUES (8, 'https://other.example/a', 'https://example.com/a', '/tmp/a', '/tmp/a.download', 1, '', '', '[]', 0, 0, 1, 0, 1, 0, 0);
        INSERT INTO Downloads VALUES (9, 'https://example.com/a', 'https://example.com/a', '/tmp/a', '/tmp/a.download', 1, '', '', '[]', 0, 0, 0, 0, 1, 0, 1);
        INSERT INTO Downloads VALUES (10, 'https://files.example.com/a', 'https://example.com/a', '/tmp/a', '/tmp/a.download', 1, '', '', '[]', 0, 0, 1, 0, 1, 0, 1);
        INSERT INTO Downloads VALUES (11, 'https://files.example.com/a', 'https://example.com/a', '/tmp/a', '/tmp/a.download', 1, '', '', '[]', 0, 0, 1, 0, 1, 1, 1);
    )#"));
    auto store = create_store(database);

    struct Expected {
        bool is_same_site { false };
        bool is_same_site_after_starting_over { false };
        bool has_network_isolation_key { false };
        bool can_restart { false };
        bool can_retry { false };
    };
    Array const expected {
        Expected { true, true, true, true, true },
        Expected { true, true, true, true, true },
        Expected { false, false, false, false, false },
        Expected { false, true, true, false, true },
        Expected { true, true, true, true, true },
        Expected { false, false, false, false, false },
        Expected { false, false, false, false, false },
        Expected { false, false, false, false, false },
        Expected { true, true, true, false, true },
        Expected { true, true, true, true, true },
        Expected { true, true, true, true, true },
    };
    size_t count = 0;
    store->for_each_resumable_download([&](auto const& download, auto const& request_context) {
        auto parse = [](auto bytes) { return URL::Parser::basic_parse(string(bytes)).release_value(); };
        auto const& expectation = expected[count++];
        EXPECT_EQ(download.can_restart_from_zero, expectation.can_restart);
        EXPECT_EQ(download.can_retry, expectation.can_retry);
        EXPECT(download.credentials == WebView::FFI::DownloadCredentials::Include);
        EXPECT(download.retry_credentials == WebView::FFI::DownloadCredentials::Include);

        WebView::DownloadRequestContext context { request_context, parse(download.display_url), parse(download.url) };
        EXPECT_EQ(context.same_site_context().status == HTTP::Cookie::SameSiteStatus::SameSite, expectation.is_same_site);
        EXPECT_EQ(context.network_isolation_key().has_value(), expectation.has_network_isolation_key);
        context.start_over();
        EXPECT_EQ(context.same_site_context().status == HTTP::Cookie::SameSiteStatus::SameSite, expectation.is_same_site_after_starting_over);
        EXPECT_EQ(context.network_isolation_key().has_value(), expectation.has_network_isolation_key);
    });
    EXPECT_EQ(count, expected.size());
}

// Saves progress of a download the way that 2026.52.0 does, which knows no request contexts.
static void save_as_older_version(Database::Database& database, WebView::FFI::DownloadRecord const& download)
{
    auto statement = MUST(database.prepare_statement(R"#(
        INSERT INTO Downloads (id, url, display_url, destination, temporary_destination, total_size, etag, last_modified, segments, can_restart_from_zero, may_replace_destination, same_site, top_level_navigation, safe_method, created_time, updated_time)
        VALUES (?, ?, ?, ?, ?, 4096, '', '', ?, ?, 0, 1, 0, 1, 0, 0)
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
            top_level_navigation = excluded.top_level_navigation,
            safe_method = excluded.safe_method,
            updated_time = excluded.updated_time;
    )#"sv));
    auto text = [](WebView::FFI::FfiBytes bytes) { return MUST(String::from_utf8(StringView { ReadonlyBytes { bytes.data, bytes.length } })); };
    database.execute_statement(statement, {}, download.id, text(download.url), text(download.display_url), string(download.destination), string(download.temporary_destination), text(download.segments), download.can_restart_from_zero);
}

static i64 query_number(Database::Database& database, StringView query)
{
    auto statement = MUST(database.prepare_statement(query));
    i64 number = -1;
    database.execute_statement(statement, [&](auto statement_id) -> ErrorOr<void> {
        number = database.result_column<i64>(statement_id, 0);
        return {};
    });
    return number;
}

TEST_CASE(older_versions_can_use_the_database)
{
    auto database = create_database();
    auto store = create_store(database);

    EXPECT_EQ(MUST(database->schema_version("Downloads"sv)), 4u);
    store->save_download(example_download(), example_request_context());

    auto check_context = [&](bool has_context) {
        size_t count = 0;
        store->for_each_resumable_download([&](auto const& download, auto const& request_context) {
            ++count;
            EXPECT(request_context.is_started_by_page);
            EXPECT_EQ(request_context.top_level_site.has_value(), has_context);
            EXPECT_EQ(download.credentials == WebView::FFI::DownloadCredentials::Omit, has_context);
            if (has_context)
                return;
            WebView::DownloadRequestContext context { request_context, URL::Parser::basic_parse(string(download.display_url)).release_value(), URL::Parser::basic_parse(string(download.url)).release_value() };
            EXPECT(!context.network_isolation_key().has_value());
        });
        EXPECT_EQ(count, 1u);
    };

    auto progressed = example_download();
    progressed.segments = bytes("[2]"sv);
    save_as_older_version(database, progressed);
    check_context(true);

    auto redirected = progressed;
    redirected.url = bytes("https://mirror.example/big.iso"sv);
    save_as_older_version(database, redirected);
    check_context(false);

    store->save_download(redirected, example_request_context());
    check_context(true);

    auto retried = redirected;
    retried.temporary_destination = bytes("/home/anon/Downloads/big.iso.7.def.download"sv);
    save_as_older_version(database, retried);
    check_context(false);

    store->save_download(retried, example_request_context());
    check_context(true);

    auto count_contexts = [&] { return query_number(database, "SELECT COUNT(*) FROM DownloadRequestContexts;"sv); };
    MUST(database->execute_raw("DELETE FROM Downloads;"));
    EXPECT_EQ(count_contexts(), 1);
    store = create_store(database);
    EXPECT_EQ(count_contexts(), 0);

    store->save_download(example_download(), example_request_context());
    EXPECT_EQ(count_contexts(), 1);
    store->remove_download(example_download().id);
    EXPECT_EQ(count_contexts(), 0);
}

TEST_CASE(older_versions_see_if_a_download_is_same_site)
{
    using HTTP::Cookie::SameSiteStatus;

    auto check = [](bool is_started_by_page, bool is_top_level_navigation, SameSiteStatus status) {
        auto database = create_database();
        auto store = create_store(database);

        store->save_download(example_download(), { .is_started_by_page = is_started_by_page, .same_site_context = { .status = status, .is_top_level_navigation = is_top_level_navigation, .is_safe_method = true } });

        EXPECT_EQ(query_number(database, "SELECT same_site FROM Downloads;"sv), status == SameSiteStatus::SameSite ? 1 : 0);
        store->for_each_resumable_download([&](auto const&, auto const& request_context) {
            EXPECT(request_context.same_site_context.status == status);
        });
    };
    check(false, false, SameSiteStatus::SameSite);
    check(true, false, SameSiteStatus::SameSite);
    check(true, true, SameSiteStatus::SameSite);
    check(true, true, SameSiteStatus::CrossSite);
}

static NonnullRefPtr<Web::Fetch::Infrastructure::Request> request_for_frame(URL::URL const& top_level_url, URL::URL const& parent_url, Web::Fetch::Infrastructure::HasCrossSiteAncestor parent_has_cross_site_ancestor, URL::URL const& url)
{
    using namespace Web::Fetch::Infrastructure;

    auto request = Request::create();
    request->set_url(url);
    request->set_mode(Request::Mode::Navigate);
    request->set_destination(Request::Destination::IFrame);
    request->set_reserved_client_snapshot(make_ref_counted<ReservedClientContextSnapshot>(ReservedClientContext {
        .id = {},
        .environment = {
            .creation_url = url,
            .top_level_creation_url = top_level_url,
            .top_level_origin = top_level_url.origin(),
        },
        .kind = ReservedClientContext::Environment {
            .target_browsing_context = ReservedClientContext::TargetBrowsingContext::Nested,
            .parent = ReservedClientContext::Parent {
                .active_document_origin = parent_url.origin(),
                .active_document_has_cross_site_ancestor = parent_has_cross_site_ancestor,
            },
        },
    }));
    return request;
}

TEST_CASE(restored_download_of_a_frame_has_the_same_partition_wherever_it_is_redirected)
{
    using Web::Fetch::Infrastructure::HasCrossSiteAncestor;

    auto parse = [](StringView url) { return URL::Parser::basic_parse(url).release_value(); };
    auto top = parse("https://top.example/"sv);
    auto other = parse("https://other.example/"sv);
    auto third = parse("https://third.example/file"sv);

    auto check = [&](URL::URL const& parent, HasCrossSiteAncestor parent_has_cross_site_ancestor) {
        for (auto const& first_url : { top, other, third }) {
            WebView::DownloadRequestContext context { *request_for_frame(top, parent, parent_has_cross_site_ancestor, first_url) };
            WebView::DownloadRequestContext restored { context.save(), first_url, first_url };
            for (auto const& url : { first_url, top, other, third }) {
                context.set_current_url(url);
                restored.set_current_url(url);
                EXPECT(context.network_isolation_key().has_value());
                EXPECT(context.network_isolation_key() == restored.network_isolation_key());
            }
        }
    };
    check(top, HasCrossSiteAncestor::No);
    check(top, HasCrossSiteAncestor::Yes);
    check(other, HasCrossSiteAncestor::Yes);
}

TEST_CASE(restored_download_has_the_same_cookies_as_before_wherever_it_is_redirected)
{
    using namespace Web::Fetch::Infrastructure;
    using HTTP::Cookie::SameSiteStatus;

    auto parse = [](StringView url) { return URL::Parser::basic_parse(url).release_value(); };
    auto first_url = parse("https://first.example/file"sv);
    auto other = parse("https://other.example/file"sv);

    struct Navigation {
        Optional<URL::URL> url_of_initiator {};
        Optional<SameSiteStatus> status_of_reloaded_document {};
    };
    for (auto const& navigation : {
             Navigation {},
             Navigation { .url_of_initiator = first_url },
             Navigation { .url_of_initiator = other },
             Navigation { .url_of_initiator = first_url, .status_of_reloaded_document = SameSiteStatus::CrossSite },
             Navigation { .url_of_initiator = other, .status_of_reloaded_document = SameSiteStatus::SameSite },
         }) {
        auto request = Request::create();
        request->set_url(first_url);
        request->set_mode(Request::Mode::Navigate);
        request->set_destination(Request::Destination::Document);
        if (auto const& url = navigation.url_of_initiator; url.has_value()) {
            request->set_client_snapshot(make_ref_counted<ClientContextSnapshot>(ClientContext {
                .origin = url->origin(),
                .site_for_cookies = url->origin(),
                .environment = { .creation_url = *url, .top_level_creation_url = *url, .top_level_origin = url->origin() },
                .has_cross_site_ancestor = HasCrossSiteAncestor::No,
                .navigable_id = {},
                .top_level_traversable_id = {},
                .document_id = {},
                .id = {},
                .active_service_worker = {},
                .referrer_source = {},
                .content_blocker_source_url = {},
                .web_request_document_url = {},
                .keepalive_quota_accountant = KeepaliveQuotaAccountant::create(),
            }));
        }
        if (auto status = navigation.status_of_reloaded_document; status.has_value())
            request->set_reloaded_document_same_site_status(*status);

        for (auto const& current_url : { first_url, other }) {
            WebView::DownloadRequestContext context { *request };
            context.set_current_url(current_url);
            WebView::DownloadRequestContext restored { context.save(), first_url, current_url };

            auto check_redirects = [&] {
                for (auto const& url : { current_url, other, first_url }) {
                    context.set_current_url(url);
                    restored.set_current_url(url);
                    EXPECT(context.same_site_context().status == restored.same_site_context().status);
                    EXPECT(context.same_site_context().is_top_level_navigation && restored.same_site_context().is_top_level_navigation);
                    EXPECT(context.network_isolation_key() == restored.network_isolation_key());
                }
            };
            check_redirects();
            context.start_over();
            restored.start_over();
            EXPECT(context.same_site_context().status == restored.same_site_context().status);
            check_redirects();
        }
    }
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
