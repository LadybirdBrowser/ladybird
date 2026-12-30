/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <LibCore/Directory.h>
#include <LibCore/StandardPaths.h>
#include <LibDatabase/Database.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/FaviconStore.h>
#include <LibWebView/HistoryStore.h>
#include <LibWebView/URL.h>

static URL::URL parse_url(StringView url)
{
    auto parsed_url = URL::Parser::basic_parse(url);
    VERIFY(parsed_url.has_value());
    return parsed_url.release_value();
}

static NonnullOwnPtr<WebView::HistoryStore> create_persisted_store(Database::Database& database)
{
    VERIFY(MUST(WebView::FaviconStore::migrate_schema(database)) == Database::MigrationOutcome::Success);
    VERIFY(MUST(WebView::HistoryStore::migrate_schema(database)) == Database::MigrationOutcome::Success);
    return MUST(WebView::HistoryStore::create(database));
}

static String add_test_favicon(WebView::FaviconStore& favicon_store)
{
    auto hash = favicon_store.add_favicon(MUST(ByteBuffer::copy("foo"sv.bytes())));
    VERIFY(hash.has_value());
    return hash.release_value();
}

static void populate_history_for_url_autocomplete_tests(WebView::HistoryStore& store)
{
    store.record_visit(parse_url("https://www.google.com/"sv), {}, UnixDateTime::from_seconds_since_epoch(30));
    store.record_visit(parse_url("https://x.com/"sv), {}, UnixDateTime::from_seconds_since_epoch(20));
    store.record_visit(parse_url("https://github.com/LadybirdBrowser/ladybird"sv), {}, UnixDateTime::from_seconds_since_epoch(10));
}

static void expect_history_autocomplete_ignores_url_boilerplate(WebView::HistoryStore& store)
{
    populate_history_for_url_autocomplete_tests(store);

    EXPECT(store.autocomplete_entries("https://"sv, 8).is_empty());
    EXPECT(store.autocomplete_entries("https://www."sv, 8).is_empty());
    EXPECT(store.autocomplete_entries("www."sv, 8).is_empty());

    auto git_entries = store.autocomplete_entries("git"sv, 8);
    VERIFY(git_entries.size() == 1);
    EXPECT_EQ(git_entries[0].url, "https://github.com/LadybirdBrowser/ladybird"_string);

    auto https_goo_entries = store.autocomplete_entries("https://goo"sv, 8);
    VERIFY(https_goo_entries.size() == 1);
    EXPECT_EQ(https_goo_entries[0].url, "https://www.google.com/"_string);

    store.record_visit(parse_url("https://git:8443/docs"sv), {}, UnixDateTime::from_seconds_since_epoch(5));
    auto exact_host = store.autocomplete_entries("GIT"sv, 1);
    VERIFY(exact_host.size() == 1);
    EXPECT_EQ(exact_host.first().url, "https://git:8443/docs"sv);

    store.record_visit(parse_url("https://example.org/redirect?to=https://x.com/"sv), {}, UnixDateTime::from_seconds_since_epoch(40));
    auto nested_url_entries = store.autocomplete_entries("example.org/redirect?to=https://x"sv, 8);
    VERIFY(nested_url_entries.size() == 1);
    EXPECT_EQ(nested_url_entries[0].url, "https://example.org/redirect?to=https://x.com/"_string);
}

static void expect_history_autocomplete_requires_three_characters_for_title_matches(WebView::HistoryStore& store)
{
    store.record_visit(parse_url("https://example.com/"sv), "Foo bar baz wip wap wop"_string, UnixDateTime::from_seconds_since_epoch(10));

    EXPECT(store.autocomplete_entries("w"sv, 8).is_empty());
    EXPECT(store.autocomplete_entries("wi"sv, 8).is_empty());

    auto entries = store.autocomplete_entries("wip"sv, 8);
    VERIFY(entries.size() == 1);
    EXPECT_EQ(entries[0].url, "https://example.com/"_string);
}

static void expect_history_autocomplete_matches_decoded_address_text(WebView::HistoryStore& store)
{
    store.record_visit(parse_url("https://xn--bcher-kva.de/stra%C3%9Fe"sv), "Katalog"_string, UnixDateTime::from_seconds_since_epoch(10));
    store.record_visit(parse_url("https://example.com/"sv), "Example"_string, UnixDateTime::from_seconds_since_epoch(20));

    for (auto query : { "bücher"sv, "Bücher.de/str"sv, "straße"sv, "xn--bcher"sv, "kat"sv }) {
        auto entries = store.autocomplete_entries(query, 8);
        EXPECT_EQ(entries.size(), 1u);
        if (entries.size() == 1)
            EXPECT_EQ(entries[0].url, "https://xn--bcher-kva.de/stra%C3%9Fe"_string);
    }

    EXPECT(store.autocomplete_entries("ß"sv, 8).is_empty());

    store.record_visit(parse_url("https://xn--r8jz45g.jp/"sv), "Example"_string, UnixDateTime::from_seconds_since_epoch(30));
    auto entries = store.autocomplete_entries("例え"sv, 8);
    EXPECT_EQ(entries.size(), 1u);
    if (entries.size() == 1)
        EXPECT_EQ(entries[0].url, "https://xn--r8jz45g.jp/"_string);

    store.record_visit(parse_url("https://example.org/c3/file-a9cole"sv), "File"_string, UnixDateTime::from_seconds_since_epoch(40));
    store.record_visit(parse_url("https://example.org/%C3%A9cole"sv), "School"_string, UnixDateTime::from_seconds_since_epoch(50));
    entries = store.autocomplete_entries("école"sv, 8);
    EXPECT_EQ(entries.size(), 1u);
    if (entries.size() == 1)
        EXPECT_EQ(entries[0].url, "https://example.org/%C3%A9cole"_string);

    store.record_visit(parse_url("https://example.net/"sv), "例え.jp"_string, UnixDateTime::from_seconds_since_epoch(60));
    entries = store.autocomplete_entries("例え.jp"sv, 1);
    EXPECT_EQ(entries.size(), 1u);
    if (entries.size() == 1)
        EXPECT_EQ(entries[0].url, "https://xn--r8jz45g.jp/"_string);

    store.record_visit(parse_url("https://xn--bcher-kva.de/caf%C3%A9?next=https://example.org"sv), "Café"_string, UnixDateTime::from_seconds_since_epoch(70));
    entries = store.autocomplete_entries("https://bücher.de/café?next=https://example.org"sv, 8);
    EXPECT_EQ(entries.size(), 1u);
    if (entries.size() == 1)
        EXPECT_EQ(entries[0].url, "https://xn--bcher-kva.de/caf%C3%A9?next=https://example.org"_string);
}

static void expect_history_autocomplete_requires_three_characters_for_non_prefix_url_matches(WebView::HistoryStore& store)
{
    store.record_visit(parse_url("https://example.com/wip-path"sv), "Example"_string, UnixDateTime::from_seconds_since_epoch(10));

    EXPECT(store.autocomplete_entries("w"sv, 8).is_empty());
    EXPECT(store.autocomplete_entries("wi"sv, 8).is_empty());

    auto entries = store.autocomplete_entries("wip"sv, 8);
    VERIFY(entries.size() == 1);
    EXPECT_EQ(entries[0].url, "https://example.com/wip-path"_string);
}

static void expect_history_autocomplete_entries_include_metadata(WebView::HistoryStore& store, String const& favicon_hash)
{
    auto google_url = parse_url("https://www.google.com/"sv);
    auto github_url = parse_url("https://github.com/LadybirdBrowser/ladybird"sv);

    store.record_visit(google_url, "Google"_string, UnixDateTime::from_seconds_since_epoch(20));
    store.update_favicon(google_url, favicon_hash);
    store.record_visit(github_url, "Ladybird repository"_string, UnixDateTime::from_seconds_since_epoch(10));

    auto entries = store.autocomplete_entries("goo"sv, 8);
    VERIFY(entries.size() == 1);
    EXPECT_EQ(entries[0].url, "https://www.google.com/"_string);
    EXPECT_EQ(entries[0].title, Optional<String> { "Google"_string });
    VERIFY(entries[0].favicon_png.has_value());
    EXPECT(entries[0].favicon_png->bytes() == "foo"sv.bytes());
    EXPECT_EQ(entries[0].visit_count, 1u);
    EXPECT_EQ(entries[0].last_visited_time, UnixDateTime::from_seconds_since_epoch(20));
}

static void expect_history_ranking_signals_track_visit_intent(WebView::HistoryStore& store)
{
    auto url = parse_url("https://example.com/"sv);
    auto first_visit = UnixDateTime::from_seconds_since_epoch(1'000'000);
    auto reload = UnixDateTime::from_seconds_since_epoch(1'000'000 + 86'400);
    auto redirect = UnixDateTime::from_seconds_since_epoch(1'000'000 + 2 * 86'400);
    auto direct_visit = UnixDateTime::from_seconds_since_epoch(1'000'000 + 30 * 86'400);
    auto restore = UnixDateTime::from_seconds_since_epoch(1'000'000 + 31 * 86'400);

    store.record_visit(url, {}, first_visit, WebView::HistoryVisitTransition::Link);
    store.record_visit(url, {}, reload, WebView::HistoryVisitTransition::Reload);
    store.record_visit(url, {}, redirect, WebView::HistoryVisitTransition::Redirect);
    store.record_visit(url, {}, direct_visit, WebView::HistoryVisitTransition::Omnibox);
    store.record_visit(url, {}, restore, WebView::HistoryVisitTransition::Restore);

    auto entry = store.entry_for_url(url);
    VERIFY(entry.has_value());
    EXPECT_EQ(entry->visit_count, 5u);
    EXPECT_EQ(entry->direct_visit_count, 1u);
    EXPECT_EQ(entry->last_visited_time, restore);
    EXPECT_EQ(entry->last_qualifying_visit_time, direct_visit);
    EXPECT_EQ(entry->last_direct_visit_time, direct_visit);
    EXPECT_EQ(entry->score_updated_at, direct_visit);
    EXPECT_APPROXIMATE(entry->decayed_visit_score, 1.5);
    EXPECT_APPROXIMATE(entry->decayed_direct_score, 1.0);
}

static void expect_omnibox_engagements_are_normalized_and_accumulated(WebView::HistoryStore& store)
{
    store.record_omnibox_engagement({
                                        .input = "  HTTPS://WWW.DoCs  "_string,
                                        .destination_kind = WebView::OmniboxDestinationKind::URL,
                                        .destination = "https://example.com/manual#first"_string,
                                        .was_explicit = true,
                                    },
        UnixDateTime::from_seconds_since_epoch(10));
    store.record_omnibox_engagement({
                                        .input = "docs"_string,
                                        .destination_kind = WebView::OmniboxDestinationKind::URL,
                                        .destination = "https://example.com/manual#second"_string,
                                        .was_explicit = false,
                                    },
        UnixDateTime::from_seconds_since_epoch(20));
    store.record_omnibox_engagement({
                                        .input = "  Lady   Bird  "_string,
                                        .destination_kind = WebView::OmniboxDestinationKind::Search,
                                        .destination = "Ladybird Browser"_string,
                                        .was_explicit = true,
                                    },
        UnixDateTime::from_seconds_since_epoch(30));
    store.record_omnibox_engagement({
                                        .input = "example.org/redirect?to=https://x"_string,
                                        .destination_kind = WebView::OmniboxDestinationKind::URL,
                                        .destination = "https://example.org/redirect?to=https://x.com/"_string,
                                        .was_explicit = true,
                                    },
        UnixDateTime::from_seconds_since_epoch(40));

    auto url_engagements = store.omnibox_engagements("DO"sv);
    VERIFY(url_engagements.size() == 2);
    auto first_fragment = url_engagements.find_if([](auto const& engagement) {
        return engagement.destination == "https://example.com/manual#first"sv;
    });
    VERIFY(first_fragment != url_engagements.end());
    EXPECT_EQ(first_fragment->normalized_input, "docs"sv);
    EXPECT_EQ(first_fragment->destination_kind, WebView::OmniboxDestinationKind::URL);
    EXPECT_EQ(first_fragment->explicit_use_count, 1u);
    EXPECT_EQ(first_fragment->default_use_count, 0u);
    EXPECT_EQ(first_fragment->last_used_time, UnixDateTime::from_seconds_since_epoch(10));

    auto second_fragment = url_engagements.find_if([](auto const& engagement) {
        return engagement.destination == "https://example.com/manual#second"sv;
    });
    VERIFY(second_fragment != url_engagements.end());
    EXPECT_EQ(second_fragment->normalized_input, "docs"sv);
    EXPECT_EQ(second_fragment->destination_kind, WebView::OmniboxDestinationKind::URL);
    EXPECT_EQ(second_fragment->explicit_use_count, 0u);
    EXPECT_EQ(second_fragment->default_use_count, 1u);
    EXPECT_EQ(second_fragment->last_used_time, UnixDateTime::from_seconds_since_epoch(20));

    auto search_engagements = store.omnibox_engagements("lady"sv);
    VERIFY(search_engagements.size() == 1);
    EXPECT_EQ(search_engagements[0].normalized_input, "lady bird"sv);
    EXPECT_EQ(search_engagements[0].destination_kind, WebView::OmniboxDestinationKind::Search);
    EXPECT_EQ(search_engagements[0].destination, "ladybird browser"sv);
    EXPECT(store.omnibox_engagements("unrelated"sv).is_empty());

    auto nested_url_engagements = store.omnibox_engagements("example.org/redirect?to=https://x"sv);
    VERIFY(nested_url_engagements.size() == 1);
    EXPECT_EQ(nested_url_engagements[0].normalized_input, "example.org/redirect?to=https://x"sv);
    EXPECT_EQ(nested_url_engagements[0].destination, "https://example.org/redirect?to=https://x.com/"sv);
    EXPECT(store.omnibox_engagements("x"sv).is_empty());
}

static void expect_history_page_entries_are_paginated_and_searchable(WebView::HistoryStore& store)
{
    store.record_visit(parse_url("https://www.alpha.example.com/path"sv), "Alpha docs"_string, UnixDateTime::from_seconds_since_epoch(10));
    store.record_visit(parse_url("https://beta.example.com/"sv), "Beta page"_string, UnixDateTime::from_seconds_since_epoch(30));
    store.record_visit(parse_url("https://gamma.example.com/search"sv), "Gamma search"_string, UnixDateTime::from_seconds_since_epoch(20));
    store.record_visit(parse_url("https://docs.ladybird.dev/"sv), "Ladybird docs"_string, UnixDateTime::from_seconds_since_epoch(40));

    auto paginated_entries = store.list_entries({}, 1, 2);
    VERIFY(paginated_entries.size() == 2);
    EXPECT_EQ(paginated_entries[0].url, "https://beta.example.com/"_string);
    EXPECT_EQ(paginated_entries[1].url, "https://gamma.example.com/search"_string);

    auto url_search_entries = store.list_entries("https://www.alpha"sv, 0, 10);
    VERIFY(url_search_entries.size() == 1);
    EXPECT_EQ(url_search_entries[0].url, "https://www.alpha.example.com/path"_string);

    auto title_search_entries = store.list_entries("docs"sv, 0, 10);
    VERIFY(title_search_entries.size() == 2);
    EXPECT_EQ(title_search_entries[0].url, "https://docs.ladybird.dev/"_string);
    EXPECT_EQ(title_search_entries[1].url, "https://www.alpha.example.com/path"_string);

    auto ranged_entries = store.list_entries({}, 0, 10, { .visited_since = UnixDateTime::from_seconds_since_epoch(20), .visited_until = UnixDateTime::from_seconds_since_epoch(30) });
    VERIFY(ranged_entries.size() == 2);
    EXPECT_EQ(ranged_entries[0].url, "https://beta.example.com/"_string);
    EXPECT_EQ(ranged_entries[1].url, "https://gamma.example.com/search"_string);

    auto word_entries = store.list_entries("DOCS ladybird"sv, 0, 10, { .match_each_word = true });
    VERIFY(word_entries.size() == 1);
    EXPECT_EQ(word_entries[0].url, "https://docs.ladybird.dev/"_string);
    EXPECT(store.list_entries("docs ladybird"sv, 0, 10).is_empty());
}

static void expect_history_entries_can_be_removed(WebView::HistoryStore& store)
{
    auto example_url = parse_url("https://example.com/"sv);
    auto other_url = parse_url("https://other.example.com/"sv);

    store.record_visit(example_url, "Example"_string, UnixDateTime::from_seconds_since_epoch(10));
    store.record_visit(other_url, "Other"_string, UnixDateTime::from_seconds_since_epoch(20));
    store.record_omnibox_engagement({
        .input = "example"_string,
        .destination_kind = WebView::OmniboxDestinationKind::URL,
        .destination = MUST(String::formatted("{}#fragment", example_url.serialize())),
        .was_explicit = true,
    });
    store.record_omnibox_engagement({
        .input = "other"_string,
        .destination_kind = WebView::OmniboxDestinationKind::URL,
        .destination = other_url.serialize(),
        .was_explicit = true,
    });

    store.remove_entry_for_url(example_url);

    EXPECT(!store.entry_for_url(example_url).has_value());
    EXPECT(store.entry_for_url(other_url).has_value());
    EXPECT(store.omnibox_engagements("example"sv).is_empty());
    EXPECT_EQ(store.omnibox_engagements("other"sv).size(), 1u);
}

static void expect_bookmarked_history_deletion_can_preserve_engagements(WebView::HistoryStore& store)
{
    auto example_url = parse_url("https://example.com/"sv);
    store.record_visit(example_url, "Example"_string, UnixDateTime::from_seconds_since_epoch(10));
    store.record_omnibox_engagement({
        .input = "example"_string,
        .destination_kind = WebView::OmniboxDestinationKind::URL,
        .destination = example_url.serialize(),
        .was_explicit = true,
    });

    store.remove_entry_for_url(example_url, WebView::RemoveHistoryEntryEngagements::No);

    EXPECT(!store.entry_for_url(example_url).has_value());
    EXPECT_EQ(store.omnibox_engagements("example"sv).size(), 1u);
}

static void expect_clearing_history_clears_all_engagements(WebView::HistoryStore& store)
{
    auto example_url = parse_url("https://example.com/"sv);
    store.record_visit(example_url, "Example"_string, UnixDateTime::from_seconds_since_epoch(10));
    store.record_omnibox_engagement({
                                        .input = "example"_string,
                                        .destination_kind = WebView::OmniboxDestinationKind::URL,
                                        .destination = example_url.serialize(),
                                        .was_explicit = true,
                                    },
        UnixDateTime::from_seconds_since_epoch(20));

    store.remove_entries_accessed_since(UnixDateTime::earliest());

    EXPECT(!store.entry_for_url(example_url).has_value());
    EXPECT(store.omnibox_engagements("example"sv).is_empty());
}

static void expect_history_entries_for_same_site_can_be_removed(WebView::HistoryStore& store, Database::Database* database = nullptr)
{
    auto example_url = parse_url("https://www.example.com/"sv);
    auto subdomain_url = parse_url("https://docs.example.com/guide"sv);
    auto other_url = parse_url("https://ladybird.dev/"sv);

    store.record_visit(example_url, "Example"_string, UnixDateTime::from_seconds_since_epoch(10));
    store.record_visit(subdomain_url, "Docs"_string, UnixDateTime::from_seconds_since_epoch(20));
    store.record_visit(other_url, "Ladybird"_string, UnixDateTime::from_seconds_since_epoch(30));
    store.record_omnibox_engagement({
        .input = "docs"_string,
        .destination_kind = WebView::OmniboxDestinationKind::URL,
        .destination = subdomain_url.serialize(),
        .was_explicit = true,
    });
    // NB: An engagement whose History row is already gone, as after a removal that failed halfway, goes with the site.
    store.record_omnibox_engagement({
        .input = "news"_string,
        .destination_kind = WebView::OmniboxDestinationKind::URL,
        .destination = "https://news.example.com/"_string,
        .was_explicit = true,
    });
    store.record_omnibox_engagement({
        .input = "news"_string,
        .destination_kind = WebView::OmniboxDestinationKind::URL,
        .destination = "https://news.example.com/#top"_string,
        .was_explicit = true,
    });

    if (database) {
        // A failure after the visit deletions must roll those back too.
        TRY_OR_FAIL(database->execute_raw("CREATE TRIGGER fail_forget BEFORE DELETE ON OmniboxEngagements BEGIN SELECT RAISE(ABORT, 'injected'); END;"sv));
        EXPECT(store.remove_entries_for_same_site(example_url).is_error());
        EXPECT(store.entry_for_url(example_url).has_value());
        EXPECT(store.entry_for_url(subdomain_url).has_value());
        EXPECT(!store.omnibox_engagements("docs"sv).is_empty());
        TRY_OR_FAIL(database->execute_raw("DROP TRIGGER fail_forget;"sv));
    }

    auto removed = TRY_OR_FAIL(store.remove_entries_for_same_site(example_url));
    EXPECT_EQ(removed.size(), 2u);
    EXPECT(removed.contains_slow(example_url.serialize()));
    EXPECT(removed.contains_slow(subdomain_url.serialize()));

    EXPECT(!store.entry_for_url(example_url).has_value());
    EXPECT(!store.entry_for_url(subdomain_url).has_value());
    EXPECT(store.entry_for_url(other_url).has_value());
    EXPECT(store.omnibox_engagements("docs"sv).is_empty());
    EXPECT(store.omnibox_engagements("news"sv).is_empty());
}

TEST_CASE(record_and_lookup_history_entries)
{
    auto store = WebView::HistoryStore::create();

    auto visited_at = UnixDateTime::from_seconds_since_epoch(1234);
    store->record_visit(parse_url("https://example.com/path#fragment"sv), "Example page"_string, visited_at);
    store->record_visit(parse_url("https://example.com/path"sv), {}, visited_at);

    auto entry = store->entry_for_url(parse_url("https://example.com/path"sv));
    VERIFY(entry.has_value());

    EXPECT_EQ(entry->url, "https://example.com/path"_string);
    EXPECT_EQ(entry->title, Optional<String> { "Example page"_string });
    EXPECT_EQ(entry->visit_count, 2u);
    EXPECT_EQ(entry->last_visited_time, visited_at);
}

TEST_CASE(history_autocomplete_prefers_url_prefix_then_recency)
{
    auto store = WebView::HistoryStore::create();

    store->record_visit(parse_url("https://beta.example.com/"sv), "Alpha reference"_string, UnixDateTime::from_seconds_since_epoch(10));
    store->record_visit(parse_url("https://alpha.example.com/"sv), "Something else"_string, UnixDateTime::from_seconds_since_epoch(20));
    store->record_visit(parse_url("https://docs.example.com/"sv), "Alpha docs"_string, UnixDateTime::from_seconds_since_epoch(30));

    auto entries = store->autocomplete_entries("alpha"sv, 8);

    VERIFY(entries.size() == 3);
    EXPECT_EQ(entries[0].url, "https://alpha.example.com/"_string);
    EXPECT_EQ(entries[1].url, "https://docs.example.com/"_string);
    EXPECT_EQ(entries[2].url, "https://beta.example.com/"_string);
}

static void expect_history_autocomplete_prefers_exact_url(WebView::HistoryStore& store)
{
    store.record_visit(parse_url("https://example.com/docs"sv), {}, UnixDateTime::from_seconds_since_epoch(10));
    store.record_visit(parse_url("https://example.com/docs/child"sv), {}, UnixDateTime::from_seconds_since_epoch(20));
    store.record_visit(parse_url("https://example.com/docs/child"sv), {}, UnixDateTime::from_seconds_since_epoch(30));

    auto entries = store.autocomplete_entries("example.com/docs"sv, 1);
    VERIFY(entries.size() == 1);
    EXPECT_EQ(entries.first().url, "https://example.com/docs"sv);
}

TEST_CASE(history_autocomplete_prefers_exact_url)
{
    auto store = WebView::HistoryStore::create();
    expect_history_autocomplete_prefers_exact_url(*store);
}

TEST_CASE(persisted_history_autocomplete_prefers_exact_url)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    auto store = create_persisted_store(*database);
    expect_history_autocomplete_prefers_exact_url(*store);
}

static void expect_history_autocomplete_prefers_host_root(WebView::HistoryStore& store)
{
    store.record_visit(parse_url("http://db/"sv), {}, UnixDateTime::from_seconds_since_epoch(10));
    for (int i = 0; i < 8; ++i) {
        auto url = MUST(String::formatted("https://www.db/page-{}", i));
        auto page = parse_url(url.bytes_as_string_view());
        store.record_visit(page, {}, UnixDateTime::from_seconds_since_epoch(20));
        store.record_visit(page, {}, UnixDateTime::from_seconds_since_epoch(30));
    }

    auto entries = store.autocomplete_entries("db"sv, 8);
    VERIFY(entries.size() == 8);
    EXPECT_EQ(entries.first().url, "http://db/"sv);
}

TEST_CASE(history_autocomplete_prefers_host_root)
{
    auto store = WebView::HistoryStore::create();
    expect_history_autocomplete_prefers_host_root(*store);
}

TEST_CASE(persisted_history_autocomplete_prefers_host_root)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    auto store = create_persisted_store(*database);
    expect_history_autocomplete_prefers_host_root(*store);
}

TEST_CASE(history_autocomplete_trims_whitespace)
{
    auto store = WebView::HistoryStore::create();

    store->record_visit(parse_url("https://ladybird.dev/"sv), "Ladybird"_string, UnixDateTime::from_seconds_since_epoch(10));

    auto entries = store->autocomplete_entries("  ladybird  "sv, 8);

    VERIFY(entries.size() == 1);
    EXPECT_EQ(entries[0].url, "https://ladybird.dev/"_string);
}

TEST_CASE(history_autocomplete_ignores_www_prefix_for_host_matches)
{
    auto store = WebView::HistoryStore::create();

    store->record_visit(parse_url("https://www.google.com/"sv), "Google"_string, UnixDateTime::from_seconds_since_epoch(20));
    store->record_visit(parse_url("https://www.goodreads.com/"sv), "Goodreads"_string, UnixDateTime::from_seconds_since_epoch(10));

    auto entries = store->autocomplete_entries("goo"sv, 8);

    VERIFY(entries.size() == 2);
    EXPECT_EQ(entries[0].url, "https://www.google.com/"_string);
    EXPECT_EQ(entries[1].url, "https://www.goodreads.com/"_string);
}

TEST_CASE(history_autocomplete_ignores_scheme_and_www_boilerplate_prefixes)
{
    auto store = WebView::HistoryStore::create();
    expect_history_autocomplete_ignores_url_boilerplate(*store);
}

TEST_CASE(history_autocomplete_requires_three_characters_for_title_matches)
{
    auto store = WebView::HistoryStore::create();
    expect_history_autocomplete_requires_three_characters_for_title_matches(*store);
}

TEST_CASE(history_autocomplete_requires_three_characters_for_non_prefix_url_matches)
{
    auto store = WebView::HistoryStore::create();
    expect_history_autocomplete_requires_three_characters_for_non_prefix_url_matches(*store);
}

TEST_CASE(history_autocomplete_matches_decoded_address_text)
{
    auto store = WebView::HistoryStore::create();
    expect_history_autocomplete_matches_decoded_address_text(*store);
}

TEST_CASE(history_favicon_updates_entry)
{
    auto favicon_store = WebView::FaviconStore::create();
    auto store = WebView::HistoryStore::create(*favicon_store);
    auto url = parse_url("https://ladybird.dev/"sv);

    store->record_visit(url, "Ladybird"_string, UnixDateTime::from_seconds_since_epoch(10));
    store->update_favicon(url, add_test_favicon(*favicon_store));

    auto entry = store->entry_for_url(url);
    VERIFY(entry.has_value());
    VERIFY(entry->favicon_png.has_value());
    EXPECT(entry->favicon_png->bytes() == "foo"sv.bytes());
    EXPECT(store->referenced_favicon_hashes().is_empty());
}

static void record_root_favicon_visits(WebView::HistoryStore& history, WebView::FaviconStore& favicons)
{
    auto older_page = parse_url("https://www.example.com/older"sv);
    auto newer_page = parse_url("https://www.example.com/newer"sv);
    auto custom_icon_page = parse_url("https://www.example.com/custom"sv);
    auto older_hash = favicons.add_favicon(MUST(ByteBuffer::copy("older root icon"sv.bytes()))).release_value();
    auto newer_hash = favicons.add_favicon(MUST(ByteBuffer::copy("newer root icon"sv.bytes()))).release_value();
    auto custom_hash = favicons.add_favicon(MUST(ByteBuffer::copy("custom icon"sv.bytes()))).release_value();

    history.record_visit(older_page, {}, UnixDateTime::from_seconds_since_epoch(10));
    history.update_favicon(older_page, older_hash, true);
    history.record_visit(newer_page, {}, UnixDateTime::from_seconds_since_epoch(20));
    history.update_favicon(newer_page, newer_hash, true);
    history.record_visit(custom_icon_page, {}, UnixDateTime::from_seconds_since_epoch(30));
    history.update_favicon(custom_icon_page, custom_hash);
}

static void expect_root_favicon_fallback(WebView::HistoryStore& history)
{
    auto unvisited_page = parse_url("http://example.com/unvisited"sv);
    EXPECT(!history.entry_for_url(unvisited_page).has_value());
    auto favicon = history.root_favicon_for_url(unvisited_page);
    VERIFY(favicon.has_value());
    EXPECT(favicon->bytes() == "newer root icon"sv.bytes());

    EXPECT(!history.root_favicon_for_url(parse_url("https://sub.example.com/"sv)).has_value());
    EXPECT(!history.root_favicon_for_url(parse_url("https://example.com:8443/"sv)).has_value());
    EXPECT(history.entry_for_url(parse_url("https://www.example.com/newer"sv))->favicon_root_site.has_value());
    EXPECT(!history.entry_for_url(parse_url("https://www.example.com/custom"sv))->favicon_root_site.has_value());

    history.remove_entries_accessed_since(UnixDateTime::from_seconds_since_epoch(20));
    favicon = history.root_favicon_for_url(unvisited_page);
    VERIFY(favicon.has_value());
    EXPECT(favicon->bytes() == "older root icon"sv.bytes());
    TRY_OR_FAIL(history.remove_entries_for_same_site(unvisited_page));
    EXPECT(!history.root_favicon_for_url(unvisited_page).has_value());
}

TEST_CASE(history_finds_a_cached_root_favicon_for_an_unvisited_page)
{
    auto favicons = WebView::FaviconStore::create();
    auto history = WebView::HistoryStore::create(*favicons);
    record_root_favicon_visits(*history, *favicons);
    expect_root_favicon_fallback(*history);
}

TEST_CASE(persisted_history_finds_a_cached_root_favicon_for_an_unvisited_page)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    {
        auto history = create_persisted_store(*database);
        auto favicons = TRY_OR_FAIL(WebView::FaviconStore::create(*database));
        record_root_favicon_visits(*history, *favicons);
    }

    auto history = TRY_OR_FAIL(WebView::HistoryStore::create(*database));
    expect_root_favicon_fallback(*history);
}

TEST_CASE(history_autocomplete_entries_include_metadata)
{
    auto favicon_store = WebView::FaviconStore::create();
    auto store = WebView::HistoryStore::create(*favicon_store);
    expect_history_autocomplete_entries_include_metadata(*store, add_test_favicon(*favicon_store));
}

TEST_CASE(history_ranking_signals_track_visit_intent)
{
    auto store = WebView::HistoryStore::create();
    expect_history_ranking_signals_track_visit_intent(*store);
}

TEST_CASE(omnibox_engagements_are_normalized_and_accumulated)
{
    auto store = WebView::HistoryStore::create();
    expect_omnibox_engagements_are_normalized_and_accumulated(*store);
}

TEST_CASE(history_page_entries_are_paginated_and_searchable)
{
    auto store = WebView::HistoryStore::create();
    expect_history_page_entries_are_paginated_and_searchable(*store);
}

TEST_CASE(non_browsable_urls_are_not_recorded)
{
    auto store = WebView::HistoryStore::create();

    store->record_visit(parse_url("about:blank"sv));
    store->record_visit(parse_url("data:text/plain,hello"sv));

    EXPECT(!store->entry_for_url(parse_url("about:blank"sv)).has_value());
    EXPECT(!store->entry_for_url(parse_url("data:text/plain,hello"sv)).has_value());
}

TEST_CASE(omnibox_engagements_keep_the_scheme_of_a_typed_url)
{
    auto store = WebView::HistoryStore::create();
    auto record = [&](StringView destination) {
        store->record_omnibox_engagement({
            .input = "ext"_string,
            .destination_kind = WebView::OmniboxDestinationKind::URL,
            .destination = MUST(String::from_utf8(destination)),
            .was_explicit = true,
        });
    };
    record("moz-extension://c0ffee00-0000-4000-8000-000000000001/page.html"sv);
    record("ftp://example.com/file"sv);
    record("localhost:8080/ext"sv);

    record("mailto:a@b.c"sv);
    record("tel:5551234567"sv);
    record("sms:12345"sv);

    auto engagements = store->omnibox_engagements("ext"sv);
    VERIFY(engagements.size() == 1);
    EXPECT_EQ(engagements[0].destination, "http://localhost:8080/ext"sv);

    // NB: A destination is learned under the URL that the location bar navigates to, and only if it navigates there.
    auto destination = [](StringView text) { return WebView::normalize_omnibox_destination(text, WebView::OmniboxDestinationKind::URL); };
    auto expect_navigates_to = [&](StringView text) {
        auto classified = WebView::classify_user_input_ignoring_local_files(text);
        auto expected = classified.classification == WebView::UserInputClassification::InternalURL ? classified.url->serialize() : String {};
        EXPECT_EQ(destination(text), expected);
    };
    for (auto text : { "mailto:a@b.c"sv, "tel:5551234567"sv, "tel:+15551234567"sv, "sms:12345"sv, "geo:1,2"sv, "javascript:alert(1)"sv, "user@host"sv, "ladybird"sv }) {
        EXPECT(destination(text).is_empty());
        expect_navigates_to(text);
    }
    EXPECT_EQ(destination("localhost:8080"sv), "http://localhost:8080/"sv);
    EXPECT_EQ(destination("example.com:443/path"sv), "https://example.com/path"sv);
    EXPECT_EQ(destination("user:pw@host:8080"sv), "https://user:pw@host:8080/"sv);
    // NB: Without a port, the bar takes "user" for the scheme of the text, as for any other scheme it does not know.
    EXPECT(destination("user:pw@host"sv).is_empty());
    EXPECT(destination("user:pass@example.com"sv).is_empty());
    // NB: The bar opens an extension's page, but as with history, its URL is not learned.
    EXPECT(destination("moz-extension://c0ffee00-0000-4000-8000-000000000001/page.html"sv).is_empty());
    EXPECT_EQ(destination("[::1]:8080"sv), "http://[::1]:8080/"sv);
    for (auto text : { "localhost:8080"sv, "example.com:443/path"sv, "user:pw@host"sv, "user:pw@host:8080"sv, "user:pass@example.com"sv, "[::1]:8080"sv })
        expect_navigates_to(text);
}

TEST_CASE(disabled_history_store_ignores_updates)
{
    auto store = WebView::HistoryStore::create_disabled();
    auto url = parse_url("https://example.com/"sv);

    auto check_is_empty = [&] {
        EXPECT(!store->entry_for_url(url).has_value());
        EXPECT(store->autocomplete_entries("example"sv, 8).is_empty());
    };

    store->record_visit(url, "Example"_string, UnixDateTime::from_seconds_since_epoch(10));
    check_is_empty();

    store->update_title(url, "Example title"_string);
    check_is_empty();

    store->remove_entries_accessed_since(UnixDateTime::from_seconds_since_epoch(0));
    check_is_empty();
}

TEST_CASE(history_entries_accessed_since_can_be_removed)
{
    auto store = WebView::HistoryStore::create();

    auto older_url = parse_url("https://older.example.com/"sv);
    auto newer_url = parse_url("https://newer.example.com/"sv);

    store->record_visit(older_url, "Older"_string, UnixDateTime::from_seconds_since_epoch(10));
    store->record_visit(newer_url, "Newer"_string, UnixDateTime::from_seconds_since_epoch(20));

    store->remove_entries_accessed_since(UnixDateTime::from_seconds_since_epoch(15));

    EXPECT(store->entry_for_url(older_url).has_value());
    EXPECT(!store->entry_for_url(newer_url).has_value());
}

TEST_CASE(history_entries_can_be_removed)
{
    auto store = WebView::HistoryStore::create();
    expect_history_entries_can_be_removed(*store);
}

TEST_CASE(bookmarked_history_deletion_can_preserve_engagements)
{
    auto store = WebView::HistoryStore::create();
    expect_bookmarked_history_deletion_can_preserve_engagements(*store);
}

TEST_CASE(clearing_history_clears_all_engagements)
{
    auto store = WebView::HistoryStore::create();
    expect_clearing_history_clears_all_engagements(*store);
}

TEST_CASE(history_entries_for_same_site_can_be_removed)
{
    auto store = WebView::HistoryStore::create();
    expect_history_entries_for_same_site_can_be_removed(*store);
}

TEST_CASE(persisted_history_survives_reopen)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    {
        auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
        auto store = create_persisted_store(*database);
        auto favicon_store = TRY_OR_FAIL(WebView::FaviconStore::create(*database));
        store->record_visit(parse_url("https://persist.example.com/"sv), "Persisted title"_string, UnixDateTime::from_seconds_since_epoch(77));
        store->update_favicon(parse_url("https://persist.example.com/"sv), add_test_favicon(*favicon_store));
    }

    {
        auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
        auto store = create_persisted_store(*database);

        auto url = parse_url("https://persist.example.com/"sv);
        auto entry = store->entry_for_url(url);
        VERIFY(entry.has_value());

        EXPECT_EQ(entry->title, Optional<String> { "Persisted title"_string });
        EXPECT_EQ(entry->visit_count, 1u);
        EXPECT_EQ(entry->last_visited_time, UnixDateTime::from_seconds_since_epoch(77));
        VERIFY(entry->favicon_png.has_value());
        EXPECT(entry->favicon_png->bytes() == "foo"sv.bytes());

        // Break the lookup's favicon join while leaving the history upsert usable.
        TRY_OR_FAIL(database->execute_raw("ALTER TABLE Favicons RENAME COLUMN png_data TO unavailable;"sv));
        EXPECT(!store->record_visit(url, "Changed title"_string, UnixDateTime::from_seconds_since_epoch(78)).entry.has_value());
        TRY_OR_FAIL(database->execute_raw("ALTER TABLE Favicons RENAME COLUMN unavailable TO png_data;"sv));

        auto retry = store->record_visit(url, {}, UnixDateTime::from_seconds_since_epoch(79));
        VERIFY(retry.entry.has_value());
        EXPECT_EQ(retry.entry->visit_count, 2u);
        EXPECT_EQ(retry.entry->title, Optional<String> { "Persisted title"_string });
    }
}

TEST_CASE(persisted_history_entries_accessed_since_can_be_removed)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-remove-since-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    auto older_url = parse_url("https://older.example.com/"sv);
    auto newer_url = parse_url("https://newer.example.com/"sv);

    {
        auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
        auto store = create_persisted_store(*database);
        store->record_visit(older_url, "Older"_string, UnixDateTime::from_seconds_since_epoch(10));
        store->record_visit(newer_url, "Newer"_string, UnixDateTime::from_seconds_since_epoch(20));
        auto since = UnixDateTime::from_seconds_since_epoch(15);
        store->record_omnibox_engagement({ .input = "new"_string, .destination = newer_url.serialize(), .was_explicit = true }, UnixDateTime::from_seconds_since_epoch(20));

        // If removing omnibox choices fails, keep the visits too. The caller can retry the same removal.
        TRY_OR_FAIL(database->execute_raw("CREATE TRIGGER fail_clear BEFORE DELETE ON OmniboxEngagements BEGIN SELECT RAISE(ABORT, 'injected'); END;"sv));
        EXPECT(!store->remove_entries_accessed_since(since));
        EXPECT(store->entry_for_url(newer_url).has_value());
        EXPECT_EQ(store->omnibox_engagements("new"sv, 10).size(), 1uz);
        TRY_OR_FAIL(database->execute_raw("DROP TRIGGER fail_clear;"sv));
        EXPECT(store->remove_entries_accessed_since(since));
        EXPECT(store->omnibox_engagements("new"sv, 10).is_empty());
    }

    {
        auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
        auto store = create_persisted_store(*database);

        EXPECT(store->entry_for_url(older_url).has_value());
        EXPECT(!store->entry_for_url(newer_url).has_value());
    }
}

TEST_CASE(persisted_history_autocomplete_ignores_scheme_and_www_boilerplate_prefixes)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-autocomplete-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
    auto store = create_persisted_store(*database);

    expect_history_autocomplete_ignores_url_boilerplate(*store);
}

TEST_CASE(persisted_history_autocomplete_requires_three_characters_for_title_matches)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-title-autocomplete-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
    auto store = create_persisted_store(*database);

    expect_history_autocomplete_requires_three_characters_for_title_matches(*store);
}

TEST_CASE(persisted_history_autocomplete_requires_three_characters_for_non_prefix_url_matches)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-url-autocomplete-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
    auto store = create_persisted_store(*database);

    expect_history_autocomplete_requires_three_characters_for_non_prefix_url_matches(*store);
}

TEST_CASE(persisted_history_autocomplete_matches_decoded_address_text)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-decoded-autocomplete-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
    auto store = create_persisted_store(*database);

    expect_history_autocomplete_matches_decoded_address_text(*store);
}

TEST_CASE(persisted_history_autocomplete_entries_include_metadata)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-entry-autocomplete-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
    auto store = create_persisted_store(*database);
    auto favicon_store = TRY_OR_FAIL(WebView::FaviconStore::create(*database));

    expect_history_autocomplete_entries_include_metadata(*store, add_test_favicon(*favicon_store));
}

TEST_CASE(persisted_history_reports_distinct_referenced_favicon_hashes)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    auto store = create_persisted_store(*database);
    auto favicon_store = TRY_OR_FAIL(WebView::FaviconStore::create(*database));
    auto first_hash = favicon_store->add_favicon(MUST(ByteBuffer::copy("first"sv.bytes())));
    auto second_hash = favicon_store->add_favicon(MUST(ByteBuffer::copy("second"sv.bytes())));
    VERIFY(first_hash.has_value());
    VERIFY(second_hash.has_value());

    auto first_url = parse_url("https://first.example/"sv);
    auto duplicate_url = parse_url("https://duplicate.example/"sv);
    auto second_url = parse_url("https://second.example/"sv);
    store->record_visit(first_url);
    store->record_visit(duplicate_url);
    store->record_visit(second_url);
    store->update_favicon(first_url, *first_hash);
    store->update_favicon(duplicate_url, *first_hash);
    store->update_favicon(second_url, *second_hash);

    HashTable<String> referenced_hashes;
    for (auto& hash : store->referenced_favicon_hashes())
        referenced_hashes.set(move(hash));
    EXPECT_EQ(referenced_hashes.size(), 2uz);
    EXPECT(referenced_hashes.contains(*first_hash));
    EXPECT(referenced_hashes.contains(*second_hash));

    store->remove_entry_for_url(second_url);
    referenced_hashes.clear();
    for (auto& hash : store->referenced_favicon_hashes())
        referenced_hashes.set(move(hash));
    EXPECT_EQ(referenced_hashes.size(), 1uz);
    EXPECT(referenced_hashes.contains(*first_hash));
}

TEST_CASE(persisted_history_ranking_signals_track_visit_intent)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-ranking-signals-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
    auto store = create_persisted_store(*database);

    expect_history_ranking_signals_track_visit_intent(*store);
}

TEST_CASE(persisted_omnibox_engagements_are_normalized_and_accumulated)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-engagement-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
    auto store = create_persisted_store(*database);

    expect_omnibox_engagements_are_normalized_and_accumulated(*store);
}

TEST_CASE(persisted_negative_usage_counters_are_ignored)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    auto store = create_persisted_store(*database);

    auto corrupt_url = parse_url("https://corrupt.example/"sv);
    auto valid_url = parse_url("https://valid.example/"sv);
    store->record_visit(corrupt_url, {}, UnixDateTime::from_seconds_since_epoch(1));
    store->record_visit(valid_url, {}, UnixDateTime::from_seconds_since_epoch(2));
    TRY_OR_FAIL(database->execute_raw("UPDATE History SET visit_count = -1, direct_visit_count = -1 WHERE url = 'https://corrupt.example/';"sv));

    EXPECT(!store->entry_for_url(corrupt_url).has_value());
    auto autocomplete_entries = store->autocomplete_entries("example"sv, 8);
    EXPECT_EQ(autocomplete_entries.size(), 1uz);
    EXPECT_EQ(autocomplete_entries[0].url, "https://valid.example/"sv);
    auto listed_entries = store->list_entries(""sv, 0, 8);
    EXPECT_EQ(listed_entries.size(), 1uz);
    EXPECT_EQ(listed_entries[0].url, "https://valid.example/"sv);

    store->record_omnibox_engagement({
                                         .input = "corrupt"_string,
                                         .destination_kind = WebView::OmniboxDestinationKind::URL,
                                         .destination = "https://corrupt.example/"_string,
                                         .was_explicit = true,
                                     },
        UnixDateTime::from_seconds_since_epoch(3));
    TRY_OR_FAIL(database->execute_raw("UPDATE OmniboxEngagements SET explicit_use_count = -1;"sv));
    EXPECT(store->omnibox_engagements("corrupt"sv).is_empty());
}

TEST_CASE(persisted_history_page_entries_are_paginated_and_searchable)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-page-list-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
    auto store = create_persisted_store(*database);

    expect_history_page_entries_are_paginated_and_searchable(*store);

    // A failed scan or page lookup must not return an empty or partial result.
    TRY_OR_FAIL(database->execute_raw("ALTER TABLE History RENAME COLUMN visit_count TO unavailable;"sv));
    EXPECT(store->most_visited_pages(4, false, false).is_error());
    EXPECT(store->try_list_entries({}, 0, 4, {}).is_error());
    TRY_OR_FAIL(database->execute_raw("ALTER TABLE History RENAME COLUMN unavailable TO visit_count;"sv));

    TRY_OR_FAIL(database->execute_raw("ALTER TABLE Favicons RENAME COLUMN png_data TO unavailable;"sv));
    EXPECT(store->most_visited_pages(4, false, true).is_error());
    TRY_OR_FAIL(database->execute_raw("ALTER TABLE Favicons RENAME COLUMN unavailable TO png_data;"sv));
    EXPECT_EQ(TRY_OR_FAIL(store->most_visited_pages(4, false, true)).size(), 4uz);
    EXPECT_EQ(TRY_OR_FAIL(store->try_list_entries({}, 0, 4, {})).size(), 4uz);

    // Skip a corrupt counter before applying the limit, just as read_entry() skips the page.
    TRY_OR_FAIL(database->execute_raw("UPDATE History SET visit_count = 10, direct_visit_count = -1 WHERE url = 'https://docs.ladybird.dev/';"sv));
    auto pages = TRY_OR_FAIL(store->most_visited_pages(1, false, false));
    VERIFY(pages.size() == 1);
    EXPECT_EQ(pages[0].url, "https://beta.example.com/"_string);
}

TEST_CASE(persisted_history_entries_can_be_removed)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-remove-entry-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
    auto store = create_persisted_store(*database);

    expect_history_entries_can_be_removed(*store);
}

TEST_CASE(persisted_bookmarked_history_deletion_can_preserve_engagements)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-bookmark-engagement-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
    auto store = create_persisted_store(*database);
    expect_bookmarked_history_deletion_can_preserve_engagements(*store);
}

TEST_CASE(persisted_clearing_history_clears_all_engagements)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-clear-engagement-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
    auto store = create_persisted_store(*database);
    expect_clearing_history_clears_all_engagements(*store);
}

TEST_CASE(persisted_history_entries_for_same_site_can_be_removed)
{
    auto database_directory = ByteString::formatted(
        "{}/ladybird-history-store-remove-site-test-{}",
        Core::StandardPaths::tempfile_directory(),
        generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(database_directory, Core::Directory::CreateDirectories::Yes));

    auto cleanup = ScopeGuard([&] {
        MUST(FileSystem::remove(database_directory, FileSystem::RecursionMode::Allowed));
    });

    auto database = TRY_OR_FAIL(Database::Database::create(database_directory, "HistoryStore"sv));
    auto store = create_persisted_store(*database);

    expect_history_entries_for_same_site_can_be_removed(*store, database.ptr());
}

TEST_CASE(persisted_history_requires_favicon_schema)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());

    EXPECT_EQ(TRY_OR_FAIL(WebView::HistoryStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    EXPECT(WebView::HistoryStore::create(*database).is_error());

    EXPECT_EQ(TRY_OR_FAIL(WebView::FaviconStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    EXPECT(!WebView::HistoryStore::create(*database).is_error());
}

TEST_CASE(newer_history_schema_reports_database_too_new)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());

    TRY_OR_FAIL(database->execute_raw("CREATE TABLE SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL);"sv));
    TRY_OR_FAIL(database->execute_raw("INSERT INTO SchemaVersions (store, version) VALUES ('History', 99);"sv));

    EXPECT_EQ(TRY_OR_FAIL(WebView::HistoryStore::migrate_schema(*database)), Database::MigrationOutcome::DatabaseTooNew);
    EXPECT_EQ(TRY_OR_FAIL(WebView::HistoryStore::migrate_schema(*database, Database::MigrationMode::CheckOnly)), Database::MigrationOutcome::DatabaseTooNew);
}

TEST_CASE(history_favicon_store_migration_drops_legacy_favicons)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    TRY_OR_FAIL(database->execute_raw(R"#(
        CREATE TABLE SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL);
        INSERT INTO SchemaVersions (store, version) VALUES ('History', 3);
        CREATE TABLE History (
            url TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            favicon TEXT,
            visit_count INTEGER NOT NULL,
            last_visited_time INTEGER NOT NULL,
            direct_visit_count INTEGER NOT NULL DEFAULT 0,
            last_qualifying_visit_time INTEGER NOT NULL DEFAULT 0,
            last_direct_visit_time INTEGER NOT NULL DEFAULT 0,
            decayed_visit_score REAL NOT NULL DEFAULT 0,
            decayed_direct_score REAL NOT NULL DEFAULT 0,
            score_updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX HistoryLastVisitedTimeIndex ON History(last_visited_time DESC);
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
        INSERT INTO History (url, title, favicon, visit_count, last_visited_time)
        VALUES ('https://example.com/', 'Example', 'Zm9v', 1, 123000);
    )#"sv));

    EXPECT_EQ(TRY_OR_FAIL(WebView::FaviconStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    EXPECT_EQ(TRY_OR_FAIL(WebView::HistoryStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto favicon_store = TRY_OR_FAIL(WebView::FaviconStore::create(*database));
    auto history_store = TRY_OR_FAIL(WebView::HistoryStore::create(*database));
    auto url = parse_url("https://example.com/"sv);

    auto migrated_entry = history_store->entry_for_url(url);
    VERIFY(migrated_entry.has_value());
    EXPECT(!migrated_entry->favicon_png.has_value());

    history_store->update_favicon(url, add_test_favicon(*favicon_store));
    auto updated_entry = history_store->entry_for_url(url);
    VERIFY(updated_entry.has_value());
    VERIFY(updated_entry->favicon_png.has_value());
    EXPECT(updated_entry->favicon_png->bytes() == "foo"sv.bytes());
}

TEST_CASE(history_ranking_signal_migration_preserves_existing_entries)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    TRY_OR_FAIL(database->execute_raw(R"#(
        CREATE TABLE SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL);
        INSERT INTO SchemaVersions (store, version) VALUES ('History', 1);
        CREATE TABLE History (
            url TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            favicon TEXT,
            visit_count INTEGER NOT NULL,
            last_visited_time INTEGER NOT NULL
        );
        INSERT INTO History (url, title, visit_count, last_visited_time)
        VALUES ('https://example.com/', 'Example', 12, 123000);
    )#"sv));

    EXPECT_EQ(TRY_OR_FAIL(WebView::FaviconStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    EXPECT_EQ(TRY_OR_FAIL(WebView::HistoryStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto store = TRY_OR_FAIL(WebView::HistoryStore::create(*database));
    auto entry = store->entry_for_url(parse_url("https://example.com/"sv));

    VERIFY(entry.has_value());
    EXPECT_EQ(entry->visit_count, 12u);
    EXPECT_EQ(entry->direct_visit_count, 0u);
    EXPECT_EQ(entry->last_qualifying_visit_time, UnixDateTime::from_seconds_since_epoch(123));
    EXPECT_EQ(entry->score_updated_at, UnixDateTime::from_seconds_since_epoch(123));
    EXPECT_APPROXIMATE(entry->decayed_visit_score, 8.0);
}
