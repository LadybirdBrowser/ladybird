/*
 * Copyright (c) 2026, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NonnullOwnPtr.h>
#include <AK/Time.h>
#include <LibDatabase/Database.h>
#include <LibHTTP/HSTS/ParsedHSTSPolicy.h>
#include <LibTest/TestCase.h>
#include <LibWebView/HSTSStore.h>

// HSTSStore is the dynamic, per-profile store only; the built-in preload list is consulted
// separately at the fetch layer (see Tests/LibHTTP/TestHSTSPreloadData.cpp). These tests use
// example.test, which is not a preloaded host, so they exercise the dynamic store in isolation.

TEST_CASE(congruent_match)
{
    auto store = WebView::HSTSStore::create();
    store->store_policy("example.test"_string, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::from_seconds(3600), false });
    EXPECT(store->is_known_hsts_host("example.test"sv));
}

TEST_CASE(superdomain_match_via_include_subdomains)
{
    auto store = WebView::HSTSStore::create();
    store->store_policy("example.test"_string, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::from_seconds(3600), true });
    EXPECT(store->is_known_hsts_host("sub.example.test"sv));
}

TEST_CASE(superdomain_not_matched_without_include_subdomains)
{
    auto store = WebView::HSTSStore::create();
    store->store_policy("example.test"_string, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::from_seconds(3600), false });
    EXPECT(!store->is_known_hsts_host("sub.example.test"sv));
}

TEST_CASE(fully_qualified_name_matches_with_and_without_its_trailing_dot)
{
    auto store = WebView::HSTSStore::create();
    store->store_policy("example.test"_string, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::from_seconds(3600), true });
    EXPECT(store->is_known_hsts_host("example.test."sv));
    EXPECT(store->is_known_hsts_host("EXAMPLE.test.."sv));
    EXPECT(store->is_known_hsts_host("sub.example.test."sv));
    EXPECT(!store->is_known_hsts_host("notexample.test."sv));
    EXPECT(!store->is_known_hsts_host("."sv));

    store->store_policy("example.test."_string, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::zero(), false });
    EXPECT(!store->is_known_hsts_host("example.test"sv));
    EXPECT(!store->is_known_hsts_host("example.test."sv));

    store->store_policy("other.test."_string, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::from_seconds(3600), false });
    EXPECT(store->is_known_hsts_host("other.test"sv));
    EXPECT(store->is_known_hsts_host("other.test."sv));
    EXPECT(!store->is_known_hsts_host("sub.other.test."sv));
}

TEST_CASE(unknown_host_is_not_hsts_known)
{
    auto store = WebView::HSTSStore::create();
    EXPECT(!store->is_known_hsts_host("example.test"sv));
}

TEST_CASE(max_age_zero_removes_dynamic_policy)
{
    auto store = WebView::HSTSStore::create();
    store->store_policy("example.test"_string, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::from_seconds(3600), false });
    EXPECT(store->is_known_hsts_host("example.test"sv));

    store->store_policy("example.test"_string, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::zero(), false });
    EXPECT(!store->is_known_hsts_host("example.test"sv));
}

TEST_CASE(remove_policies_observed_since_clears_dynamic_data)
{
    auto store = WebView::HSTSStore::create();
    store->store_policy("example.test"_string, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::from_seconds(3600), false });
    TRY_OR_FAIL(store->remove_policies_observed_since(UnixDateTime::earliest()));
    EXPECT(!store->is_known_hsts_host("example.test"sv));
}

TEST_CASE(persisted_policies_round_trip_on_fresh_database)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(WebView::HSTSStore::migrate_schema(*database)), Database::MigrationOutcome::Success);

    {
        auto store = TRY_OR_FAIL(WebView::HSTSStore::create(*database));
        store->store_policy("example.test"_string, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::from_seconds(3600), false });

        // The store flushes dirty policies to the database on destruction.
    }

    // Simulate a clock rollback between a failed timed clear and the next lookup and renewal.
    auto since = UnixDateTime::now() + AK::Duration::from_seconds(600);
    auto update = TRY_OR_FAIL(database->prepare_statement("UPDATE HSTSPolicies SET last_observed_time = ?;"sv));
    database->execute_statement(update, {}, since + AK::Duration::from_seconds(60));

    {
        auto store = TRY_OR_FAIL(WebView::HSTSStore::create(*database));
        TRY_OR_FAIL(database->execute_raw("PRAGMA query_only = ON;"));
        EXPECT(store->remove_policies_observed_since(since).is_error());
        EXPECT(store->is_known_hsts_host("example.test"sv));
        store->store_policy("example.test."_string, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::from_seconds(7200), true });
        EXPECT(store->is_known_hsts_host("sub.example.test"sv));
        TRY_OR_FAIL(database->execute_raw("PRAGMA query_only = OFF;"));
        TRY_OR_FAIL(store->remove_policies_observed_since(since));
        EXPECT(!store->is_known_hsts_host("example.test"sv));
    }
    auto reopened = TRY_OR_FAIL(WebView::HSTSStore::create(*database));
    EXPECT(!reopened->is_known_hsts_host("example.test"sv));
}

TEST_CASE(policies_saved_under_a_name_with_a_trailing_dot_still_apply)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(WebView::HSTSStore::migrate_schema(*database)), Database::MigrationOutcome::Success);

    auto insert = TRY_OR_FAIL(database->prepare_statement("INSERT INTO HSTSPolicies VALUES (?, ?, ?, ?);"sv));
    auto now = UnixDateTime::now();
    auto expiry = now + AK::Duration::from_seconds(3600);
    auto expired = now - AK::Duration::from_seconds(3600);
    database->execute_statement(insert, {}, "dotted.test."_string, expiry, true, now);
    database->execute_statement(insert, {}, "both.test"_string, expiry, true, now);
    database->execute_statement(insert, {}, "both.test."_string, expiry, false, now);
    database->execute_statement(insert, {}, "expired-with-dot.test"_string, expiry, false, now);
    database->execute_statement(insert, {}, "expired-with-dot.test."_string, expired, false, now);
    database->execute_statement(insert, {}, "expired-without-dot.test"_string, expired, false, now);
    database->execute_statement(insert, {}, "expired-without-dot.test."_string, expiry, false, now);
    database->execute_statement(insert, {}, "both-expired.test"_string, expired, false, now);
    database->execute_statement(insert, {}, "both-expired.test."_string, UnixDateTime::earliest(), false, now);

    {
        auto store = TRY_OR_FAIL(WebView::HSTSStore::create(*database));
        EXPECT(store->is_known_hsts_host("dotted.test"sv));
        EXPECT(store->is_known_hsts_host("sub.dotted.test."sv));
        EXPECT(store->is_known_hsts_host("sub.both.test"sv));
        EXPECT(store->is_known_hsts_host("expired-with-dot.test"sv));
        EXPECT(store->is_known_hsts_host("expired-without-dot.test"sv));
        EXPECT(!store->is_known_hsts_host("both-expired.test"sv));

        store->store_policy("dotted.test"_string, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::zero(), false });
    }

    auto select_names_with_trailing_dot = TRY_OR_FAIL(database->prepare_statement("SELECT domain FROM HSTSPolicies WHERE domain LIKE '%.';"sv));
    size_t names_with_trailing_dot = 0;
    database->execute_statement(select_names_with_trailing_dot, [&](auto) -> ErrorOr<void> {
        ++names_with_trailing_dot;
        return {};
    });
    EXPECT_EQ(names_with_trailing_dot, 0u);

    auto store = TRY_OR_FAIL(WebView::HSTSStore::create(*database));
    EXPECT(!store->is_known_hsts_host("dotted.test."sv));
    EXPECT(store->is_known_hsts_host("sub.both.test."sv));
    EXPECT(store->is_known_hsts_host("expired-without-dot.test"sv));
}

TEST_CASE(the_newest_policy_for_a_domain_keeps_its_own_subdomain_directive)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(WebView::HSTSStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto insert = TRY_OR_FAIL(database->prepare_statement("INSERT INTO HSTSPolicies VALUES (?, ?, ?, ?);"sv));
    auto now = UnixDateTime::now();
    auto earlier = now - AK::Duration::from_seconds(60);
    auto expiry = now + AK::Duration::from_seconds(3600);
    auto later = expiry + AK::Duration::from_seconds(3600);
    database->execute_statement(insert, {}, "example.test"_string, expiry, false, earlier);
    database->execute_statement(insert, {}, "example.test."_string, later, false, earlier);
    database->execute_statement(insert, {}, "example.test.."_string, expiry, true, now);
    database->execute_statement(insert, {}, "example.test..."_string, earlier, true, now + AK::Duration::from_seconds(60));

    database->execute_statement(insert, {}, "tie.test"_string, expiry, false, now);
    database->execute_statement(insert, {}, "tie.test."_string, expiry, true, earlier);

    {
        auto store = TRY_OR_FAIL(WebView::HSTSStore::create(*database));
    }

    auto select = TRY_OR_FAIL(database->prepare_statement("SELECT domain, expiry_time, include_sub_domains, last_observed_time FROM HSTSPolicies;"sv));
    size_t rows = 0;
    database->execute_statement(select, [&](auto row) -> ErrorOr<void> {
        ++rows;
        auto domain = database->result_column<String>(row, 0);
        EXPECT(domain.is_one_of("example.test"sv, "tie.test"sv));
        auto is_tie = domain == "tie.test"sv;
        EXPECT_EQ(database->result_column<i64>(row, 1), (is_tie ? expiry : later).milliseconds_since_epoch());
        EXPECT_EQ(database->result_column<bool>(row, 2), is_tie);
        EXPECT_EQ(database->result_column<i64>(row, 3), now.milliseconds_since_epoch());
        return {};
    });
    EXPECT_EQ(rows, 2u);
    auto store = TRY_OR_FAIL(WebView::HSTSStore::create(*database));
    EXPECT(!store->is_known_hsts_host("sub.example.test"sv));
    EXPECT(store->is_known_hsts_host("sub.tie.test"sv));
}

TEST_CASE(policies_saved_under_a_name_with_a_trailing_dot_apply_if_the_database_rejects_writes)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(WebView::HSTSStore::migrate_schema(*database)), Database::MigrationOutcome::Success);

    auto insert = TRY_OR_FAIL(database->prepare_statement("INSERT INTO HSTSPolicies VALUES (?, ?, ?, ?);"sv));
    auto now = UnixDateTime::now();
    database->execute_statement(insert, {}, "dotted.test."_string, now + AK::Duration::from_seconds(3600), false, now);

    database->execute_statement(TRY_OR_FAIL(database->prepare_statement("PRAGMA query_only = ON;"sv)), {});
    {
        auto store = TRY_OR_FAIL(WebView::HSTSStore::create(*database));
        EXPECT(store->is_known_hsts_host("dotted.test"sv));
    }
    database->execute_statement(TRY_OR_FAIL(database->prepare_statement("PRAGMA query_only = OFF;"sv)), {});

    auto store = TRY_OR_FAIL(WebView::HSTSStore::create(*database));
    EXPECT(store->is_known_hsts_host("dotted.test."sv));
}

TEST_CASE(newer_hsts_schema_reports_database_too_new)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());

    TRY_OR_FAIL(database->execute_raw("CREATE TABLE SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL);"));
    TRY_OR_FAIL(database->execute_raw("INSERT INTO SchemaVersions (store, version) VALUES ('HSTSPolicies', 99);"));

    EXPECT_EQ(TRY_OR_FAIL(WebView::HSTSStore::migrate_schema(*database)), Database::MigrationOutcome::DatabaseTooNew);
    EXPECT_EQ(TRY_OR_FAIL(WebView::HSTSStore::migrate_schema(*database, Database::MigrationMode::CheckOnly)), Database::MigrationOutcome::DatabaseTooNew);
}
