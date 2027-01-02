/*
 * Copyright (c) 2026, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NonnullOwnPtr.h>
#include <AK/QuickSort.h>
#include <LibDatabase/Database.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/CookieJar.h>

static URL::URL parse_url(StringView url)
{
    auto parsed_url = URL::Parser::basic_parse(url);
    VERIFY(parsed_url.has_value());
    return parsed_url.release_value();
}

static bool stores_cookie(URL::URL const& url, HTTP::Cookie::ParsedCookie cookie, HTTP::Cookie::Source source)
{
    auto jar = WebView::CookieJar::create();
    jar->set_cookie(url, cookie, source, {}, HTTP::Cookie::SameSiteContext::same_site());
    return !jar->get_all_cookies().is_empty();
}

TEST_CASE(cookies_round_trip_on_fresh_database)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(WebView::CookieJar::migrate_schema(*database)), Database::MigrationOutcome::Success);

    {
        auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));

        HTTP::Cookie::ParsedCookie cookie {
            .name = "foo"_string,
            .value = "bar"_string,
            .expiry_time_from_expires_attribute = UnixDateTime::now() + AK::Duration::from_seconds(3600),
        };
        jar->set_cookie(parse_url("https://example.com/"sv), cookie, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());

        // The jar flushes dirty cookies to the database on destruction.
    }

    TRY_OR_FAIL(database->execute_raw("UPDATE Cookies SET creation_time = 1;"));
    {
        auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));
        auto cookies = jar->get_all_cookies();
        EXPECT_EQ(cookies.size(), 1uz);
        EXPECT_EQ(cookies[0].name, "foo"_string);
        EXPECT_EQ(cookies[0].value, "bar"_string);

        // Only the pending replacement is new enough to match. The old row must not reappear.
        auto url = parse_url("https://example.com/"sv);
        auto replacement = HTTP::Cookie::parse_cookie(url, "foo=new; Max-Age=3600"sv).release_value();
        jar->set_cookie(url, replacement, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());
        size_t removals = 0;
        jar->set_on_cookie_change([&](auto const&, WebView::CookieChange change) {
            if (change.removed)
                ++removals;
        });

        auto since = UnixDateTime::from_milliseconds_since_epoch(2);
        Optional<HashTable<String>> domains;
        domains.emplace();
        domains->set("example.com"_string);
        TRY_OR_FAIL(database->execute_raw("PRAGMA query_only = ON;"));
        EXPECT(jar->remove_cookies_created_since(since, domains).is_error());
        EXPECT_EQ(removals, 0u);
        EXPECT_EQ(jar->get_all_cookies().size(), 1uz);

        TRY_OR_FAIL(database->execute_raw("PRAGMA query_only = OFF;"));
        TRY_OR_FAIL(jar->remove_cookies_created_since(since, domains));
        EXPECT_EQ(removals, 1u);
        EXPECT(jar->get_all_cookies().is_empty());
        auto other = TRY_OR_FAIL(WebView::CookieJar::create(*database));
        EXPECT(other->get_all_cookies().is_empty());
    }
    auto reopened = TRY_OR_FAIL(WebView::CookieJar::create(*database));
    EXPECT(reopened->get_all_cookies().is_empty());
}

TEST_CASE(only_persistent_cookies_survive_a_new_session)
{
    using namespace HTTP::Cookie;

    Test::TemporaryDirectory directory { "TestCookieJarSession"sv };
    auto url = parse_url("https://example.com/"sv);
    {
        auto database = TRY_OR_FAIL(Database::Database::create(directory.path().string(), "Ladybird"sv));
        EXPECT_EQ(TRY_OR_FAIL(WebView::CookieJar::migrate_schema(*database)), Database::MigrationOutcome::Success);
        auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));
        auto set_cookie = [&](StringView value, Source source) {
            jar->set_cookie(url, parse_cookie(url, value).release_value(), source, {}, SameSiteContext::same_site());
        };
        set_cookie("a=1; HttpOnly; Secure; SameSite=None"sv, Source::Http);
        set_cookie("b=1"sv, Source::NonHttp);
        set_cookie("c=1; HttpOnly; Secure; SameSite=None; Max-Age=3600"sv, Source::Http);
        set_cookie("d=1; Expires=Fri, 01 Jan 2100 00:00:00 GMT"sv, Source::NonHttp);
        EXPECT_EQ(jar->get_all_cookies().size(), 4uz);
    }

    using PreviousSessionCookies = WebView::CookieJar::PreviousSessionCookies;
    auto database = TRY_OR_FAIL(Database::Database::create(directory.path().string(), "Ladybird"sv));
    {
        auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database, PreviousSessionCookies::Ignore));
        EXPECT_EQ(jar->get_all_cookies().size(), 2uz);
    }
    {
        auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database, PreviousSessionCookies::Restore));
        EXPECT_EQ(jar->get_all_cookies().size(), 4uz);
    }
    {
        auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));
        EXPECT(!jar->get_named_cookie(url, "a"sv).has_value());
        EXPECT(!jar->get_named_cookie(url, "b"sv).has_value());
        EXPECT(jar->get_named_cookie(url, "c"sv).has_value());
        EXPECT(jar->get_named_cookie(url, "d"sv).has_value());
    }
    auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database, PreviousSessionCookies::Restore));
    EXPECT_EQ(jar->get_all_cookies().size(), 2uz);
}

TEST_CASE(a_write_lock_does_not_restore_session_cookies)
{
    using namespace HTTP::Cookie;

    Test::TemporaryDirectory directory { "TestCookieJarLockedSession"sv };
    auto database = TRY_OR_FAIL(Database::Database::create(directory.path().string(), "Ladybird"sv));
    EXPECT_EQ(TRY_OR_FAIL(WebView::CookieJar::migrate_schema(*database)), Database::MigrationOutcome::Success);

    auto url = parse_url("https://example.com/"sv);
    {
        auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));
        jar->set_cookie(url, parse_cookie(url, "a=1"sv).release_value(), Source::Http, {}, SameSiteContext::same_site());
    }

    auto other_connection = TRY_OR_FAIL(Database::Database::create(directory.path().string(), "Ladybird"sv));
    TRY_OR_FAIL(other_connection->execute_raw("BEGIN IMMEDIATE;"));
    {
        auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));
        EXPECT(jar->get_all_cookies().is_empty());
        jar->set_cookie(url, parse_cookie(url, "b=1"sv).release_value(), Source::Http, {}, SameSiteContext::same_site());
        TRY_OR_FAIL(other_connection->execute_raw("ROLLBACK;"));
    }

    auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database, WebView::CookieJar::PreviousSessionCookies::Restore));
    EXPECT(!jar->get_named_cookie(url, "a"sv).has_value());
    EXPECT(jar->get_named_cookie(url, "b"sv).has_value());
}

TEST_CASE(synchronizing_with_a_locked_database_keeps_the_jar_running)
{
    Test::TemporaryDirectory directory { "TestCookieJarLockedDatabase"sv };
    auto database = TRY_OR_FAIL(Database::Database::create(directory.path().string(), "Ladybird"sv));
    EXPECT_EQ(TRY_OR_FAIL(WebView::CookieJar::migrate_schema(*database)), Database::MigrationOutcome::Success);

    // Another connection holds the database's write lock while the jar synchronizes, as it does when it's destroyed.
    auto other_connection = TRY_OR_FAIL(Database::Database::create(directory.path().string(), "Ladybird"sv));
    {
        auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));
        TRY_OR_FAIL(other_connection->execute_raw("BEGIN IMMEDIATE;"));

        HTTP::Cookie::ParsedCookie cookie {
            .name = "foo"_string,
            .value = "bar"_string,
            .expiry_time_from_expires_attribute = UnixDateTime::now() + AK::Duration::from_seconds(3600),
        };
        jar->set_cookie(parse_url("https://example.com/"sv), cookie, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());
        jar->set_cookie(parse_url("https://example.org/"sv), cookie, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());
        EXPECT_EQ(jar->get_all_cookies().size(), 2uz);
    }
    TRY_OR_FAIL(other_connection->execute_raw("ROLLBACK;"));
}

TEST_CASE(same_site_cookie_storage_and_retrieval)
{
    using namespace HTTP::Cookie;

    auto url = parse_url("https://example.com/"sv);
    auto jar = WebView::CookieJar::create();
    auto strict_cookie = parse_cookie(url, "strict=1; SameSite=Strict; HttpOnly"sv).release_value();
    auto lax_cookie = parse_cookie(url, "lax=1; SameSite=Lax"sv).release_value();
    auto default_cookie = parse_cookie(url, "default=1"sv).release_value();
    auto none_cookie = parse_cookie(url, "none=1; SameSite=None; Secure"sv).release_value();

    SameSiteContext cross_site_fetch { .status = SameSiteStatus::CrossSite, .is_safe_method = true };
    SameSiteContext cross_site_post { .status = SameSiteStatus::CrossSite, .is_top_level_navigation = true };
    SameSiteContext cross_site_get { .status = SameSiteStatus::CrossSite, .is_top_level_navigation = true, .is_safe_method = true };
    SameSiteContext same_site_fetch { .status = SameSiteStatus::SameSite };

    jar->set_cookie(url, strict_cookie, Source::Http, {}, cross_site_fetch);
    jar->set_cookie(url, lax_cookie, Source::Http, {}, cross_site_fetch);
    jar->set_cookie(url, default_cookie, Source::NonHttp, {}, cross_site_fetch);
    jar->set_cookie(url, none_cookie, Source::Http, {}, cross_site_fetch);
    EXPECT_EQ(jar->get_cookie(url, Source::Http, {}, same_site_fetch), "none=1"_string);

    jar->set_cookie(url, strict_cookie, Source::Http, {}, cross_site_post);
    jar->set_cookie(url, lax_cookie, Source::Http, {}, cross_site_post);
    jar->set_cookie(url, default_cookie, Source::Http, {}, cross_site_post);
    EXPECT_EQ(jar->get_all_cookies().size(), 4uz);

    EXPECT_EQ(jar->get_cookie(url, Source::Http, {}, cross_site_fetch), "none=1"_string);
    auto post_cookies = jar->get_cookie(url, Source::Http, {}, cross_site_post);
    EXPECT(post_cookies.contains("none=1"sv));
    EXPECT(post_cookies.contains("default=1"sv));
    EXPECT(!post_cookies.contains("lax=1"sv));
    EXPECT(!post_cookies.contains("strict=1"sv));

    jar->set_lax_allowing_unsafe(LaxAllowingUnsafe::No);
    EXPECT_EQ(jar->get_cookie(url, Source::Http, {}, cross_site_post), "none=1"_string);
    EXPECT(jar->get_cookie(url, Source::Http, {}, cross_site_get).contains("default=1"sv));
    jar->set_lax_allowing_unsafe(LaxAllowingUnsafe::Yes);

    auto navigation_cookies = jar->get_cookie(url, Source::Http, {}, cross_site_get);
    EXPECT(navigation_cookies.contains("none=1"sv));
    EXPECT(navigation_cookies.contains("lax=1"sv));
    EXPECT(navigation_cookies.contains("default=1"sv));
    EXPECT(!navigation_cookies.contains("strict=1"sv));
    EXPECT_EQ(jar->get_cookie(url, Source::NonHttp, {}, cross_site_get), "none=1"_string);
    EXPECT(jar->get_cookie(url, Source::Http, {}, same_site_fetch).contains("strict=1"sv));

    auto future_default_cookie = *jar->get_named_cookie(url, "default"sv);
    future_default_cookie.name = "future-default"_string;
    future_default_cookie.creation_time += AK::Duration::from_seconds(60);
    jar->update_cookie(future_default_cookie);
    EXPECT(!jar->get_cookie(url, Source::Http, {}, cross_site_post).contains("future-default=1"sv));

    auto old_default_cookie = *jar->get_named_cookie(url, "default"sv);
    old_default_cookie.name = "old-default"_string;
    old_default_cookie.creation_time -= AK::Duration::from_seconds(121);
    jar->update_cookie(old_default_cookie);
    EXPECT(!jar->get_cookie(url, Source::Http, {}, cross_site_post).contains("old-default=1"sv));
    EXPECT(jar->get_cookie(url, Source::Http, {}, cross_site_get).contains("old-default=1"sv));

    jar->set_cookie(url, parse_cookie(url, "old-default=1"sv).release_value(), Source::Http, {}, same_site_fetch);
    EXPECT(!jar->get_cookie(url, Source::Http, {}, cross_site_post).contains("old-default=1"sv));
    jar->set_cookie(url, parse_cookie(url, "old-default=2"sv).release_value(), Source::Http, {}, same_site_fetch);
    EXPECT(jar->get_cookie(url, Source::Http, {}, cross_site_post).contains("old-default=2"sv));
}

TEST_CASE(hosts_share_the_cookies_of_a_domain_only_within_a_site)
{
    using namespace HTTP::Cookie;

    // members.linode.com and s3.amazonaws.com are public suffixes, and linode.com and amazonaws.com aren't.
    EXPECT(domain_matches("example.com"sv, "example.com"sv));
    EXPECT(domain_matches("a.b.example.com"sv, "example.com"sv));
    EXPECT(domain_matches("a.b.example.com."sv, "example.com."sv));
    EXPECT(domain_matches("a.b.example.co.uk"sv, "example.co.uk"sv));
    EXPECT(domain_matches("login.linode.com"sv, "linode.com"sv));
    EXPECT(domain_matches("members.linode.com"sv, "members.linode.com"sv));
    EXPECT(domain_matches("a.b.members.linode.com"sv, "b.members.linode.com"sv));
    EXPECT(domain_matches("a.b.localhost"sv, "b.localhost"sv));
    EXPECT(domain_matches("127.0.0.1"sv, "127.0.0.1"sv));
    EXPECT(!domain_matches("members.linode.com"sv, "linode.com"sv));
    EXPECT(!domain_matches("a.members.linode.com"sv, "linode.com"sv));
    EXPECT(!domain_matches("a.b.members.linode.com."sv, "linode.com."sv));
    EXPECT(!domain_matches("a.s3.amazonaws.com"sv, "amazonaws.com"sv));

    auto jar = WebView::CookieJar::create();
    auto set = [&](StringView url_string, StringView cookie, Source source = Source::Http) {
        auto url = parse_url(url_string);
        jar->set_cookie(url, parse_cookie(url, cookie).release_value(), source, {}, SameSiteContext::same_site());
    };
    auto get = [&](StringView url_string, Source source = Source::Http) {
        return jar->get_cookie(parse_url(url_string), source, {}, SameSiteContext::same_site());
    };

    set("https://login.linode.com/"sv, "a=1; Domain=linode.com; Path=/"sv);
    EXPECT_EQ(get("https://www.linode.com/"sv), "a=1"_string);
    for (auto url : { "https://x.members.linode.com/"sv, "https://members.linode.com/"sv }) {
        EXPECT_EQ(get(url), String {});
        EXPECT_EQ(get(url, Source::NonHttp), String {});
        set(url, "a=2; Domain=linode.com; Path=/"sv);
        set(url, "b=2; Domain=linode.com; Path=/"sv, Source::NonHttp);
        set(url, "a=; Domain=linode.com; Path=/; Max-Age=0"sv);
        EXPECT_EQ(get("https://www.linode.com/"sv), "a=1"_string);
    }

    set("https://a.x.members.linode.com/"sv, "c=1; Domain=x.members.linode.com; Path=/"sv);
    EXPECT_EQ(get("https://b.x.members.linode.com/"sv), "c=1"_string);
    EXPECT_EQ(get("https://y.members.linode.com/"sv), String {});

    // A Secure cookie keeps out only those cookies over http that some host would get along with it.
    set("https://login.linode.com/"sv, "d=1; Domain=linode.com; Path=/; Secure"sv);
    set("http://x.members.linode.com/"sv, "d=2; Path=/"sv);
    set("http://www.linode.com/"sv, "d=3; Path=/"sv);
    EXPECT(get("http://x.members.linode.com/"sv).contains("d=2"sv));
    EXPECT(!get("http://www.linode.com/"sv).contains("d=3"sv));
}

TEST_CASE(http_cookie_prefixes_require_secure_http_provenance)
{
    auto http_url = parse_url("http://attacker.example.com/"sv);
    auto https_url = parse_url("https://example.com/"sv);

    EXPECT(!stores_cookie(http_url,
        HTTP::Cookie::ParsedCookie {
            .name = "__hTtP-session"_string,
            .value = "attacker"_string,
            .domain = "example.com"_string,
            .path = "/"_string,
        },
        HTTP::Cookie::Source::NonHttp));

    EXPECT(!stores_cookie(https_url,
        HTTP::Cookie::ParsedCookie {
            .name = "__Host-Http-session"_string,
            .value = "attacker"_string,
            .path = "/"_string,
            .secure_attribute_present = true,
        },
        HTTP::Cookie::Source::Http));

    EXPECT(!stores_cookie(https_url,
        HTTP::Cookie::ParsedCookie {
            .name = "__Host-Http-session"_string,
            .value = "attacker"_string,
            .secure_attribute_present = true,
            .http_only_attribute_present = true,
        },
        HTTP::Cookie::Source::Http));

    EXPECT(!stores_cookie(https_url,
        HTTP::Cookie::ParsedCookie {
            .name = {},
            .value = "__Http-session"_string,
            .path = "/"_string,
            .secure_attribute_present = true,
            .http_only_attribute_present = true,
        },
        HTTP::Cookie::Source::Http));

    HTTP::Cookie::Cookie structured_cookie {
        .name = "__Http-session"_string,
        .value = "attacker"_string,
        .path = "/"_string,
        .secure = true,
        .host_only = true,
    };
    auto jar = WebView::CookieJar::create();
    EXPECT(jar->set_cookie_from_devtools(https_url, {}, structured_cookie).is_error());
    structured_cookie.name = "__Host-Http-session"_string;
    EXPECT(jar->set_cookie_from_devtools(https_url, {}, structured_cookie).is_error());
    structured_cookie.http_only = true;
    EXPECT(!jar->set_cookie_from_devtools(https_url, {}, structured_cookie).is_error());

    // A cookie that the new one cannot replace stays.
    auto stored_cookies = jar->get_all_cookies();
    EXPECT_EQ(stored_cookies.size(), 1uz);
    auto const& stored_cookie = stored_cookies.first();
    WebView::CookieStorageKey key { stored_cookie.name, stored_cookie.domain, stored_cookie.host_only, stored_cookie.path, stored_cookie.partition_key };
    structured_cookie.path = "/nested"_string;
    EXPECT(jar->set_cookie_from_devtools(https_url, key, structured_cookie).is_error());
    EXPECT_EQ(jar->get_all_cookies().size(), 1uz);
    structured_cookie.name = "session"_string;
    EXPECT(!jar->set_cookie_from_devtools(https_url, key, structured_cookie).is_error());
    EXPECT_EQ(jar->get_all_cookies().size(), 1uz);
    EXPECT_EQ(jar->get_all_cookies().first().name, "session"sv);

    EXPECT(stores_cookie(http_url,
        HTTP::Cookie::ParsedCookie {
            .name = "__Httq-session"_string,
            .value = "ordinary"_string,
            .domain = "example.com"_string,
            .path = "/"_string,
        },
        HTTP::Cookie::Source::NonHttp));
}

TEST_CASE(unversioned_cookie_table_is_stamped_and_preserved)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());

    // The Cookies table as created before schema versioning existed.
    TRY_OR_FAIL(database->execute_raw(R"#(
        CREATE TABLE Cookies (
            name TEXT,
            value TEXT,
            same_site INTEGER CHECK (same_site >= 0 AND same_site <= 3),
            creation_time INTEGER,
            last_access_time INTEGER,
            expiry_time INTEGER,
            domain TEXT,
            path TEXT,
            secure BOOLEAN,
            http_only BOOLEAN,
            host_only BOOLEAN,
            persistent BOOLEAN,
            PRIMARY KEY(name, domain, path)
        );
    )#"sv));
    TRY_OR_FAIL(database->execute_raw("INSERT INTO Cookies VALUES ('foo', 'bar', 0, 0, 0, 4102444800000, 'example.com', '/', 0, 0, 0, 1);"sv));

    EXPECT_EQ(TRY_OR_FAIL(WebView::CookieJar::migrate_schema(*database)), Database::MigrationOutcome::Success);

    Optional<u32> version;
    auto statement = TRY_OR_FAIL(database->prepare_statement("SELECT version FROM SchemaVersions WHERE store = 'Cookies';"sv));
    database->execute_statement(statement, [&](auto statement_id) -> ErrorOr<void> { version = database->result_column<u32>(statement_id, 0); return {}; });
    EXPECT_EQ(version, Optional<u32> { 3u });

    auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));

    // A cookie stored before cookies were partitioned stays a first-party cookie.
    auto cookies = jar->get_all_cookies();
    EXPECT_EQ(cookies.size(), 1uz);
    EXPECT_EQ(cookies[0].name, "foo"_string);
    EXPECT_EQ(cookies[0].value, "bar"_string);
    EXPECT_EQ(cookies[0].domain, "example.com"_string);
    EXPECT(cookies[0].partition_key.is_empty());
}

TEST_CASE(newer_cookie_schema_reports_database_too_new)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());

    TRY_OR_FAIL(database->execute_raw("CREATE TABLE SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL);"sv));
    TRY_OR_FAIL(database->execute_raw("INSERT INTO SchemaVersions (store, version) VALUES ('Cookies', 99);"sv));

    EXPECT_EQ(TRY_OR_FAIL(WebView::CookieJar::migrate_schema(*database)), Database::MigrationOutcome::DatabaseTooNew);
    EXPECT_EQ(TRY_OR_FAIL(WebView::CookieJar::migrate_schema(*database, Database::MigrationMode::CheckOnly)), Database::MigrationOutcome::DatabaseTooNew);
}

TEST_CASE(third_party_cookies_are_partitioned_by_top_level_site)
{
    auto jar = WebView::CookieJar::create();
    auto url = parse_url("https://widget.example/"sv);
    auto context = [](StringView top_level_site, bool has_cross_site_ancestor = false) {
        return Optional<HTTP::Cookie::PartitionContext> { { Utf16String::from_utf8(top_level_site), has_cross_site_ancestor } };
    };
    auto first_top_level_site = context("https://first.example"sv);
    auto second_top_level_site = context("https://second.example"sv);
    auto widget_site = context("https://widget.example"sv);

    // The widget's site framed in another site's frame under the widget's own top-level document.
    auto widget_site_with_cross_site_ancestor = context("https://widget.example"sv, true);

    auto set_cookie = [&](StringView name, Optional<HTTP::Cookie::PartitionContext> const& partition_context) {
        HTTP::Cookie::ParsedCookie cookie {
            .name = MUST(String::from_utf8(name)),
            .value = "1"_string,
            .path = "/"_string,
        };
        jar->set_cookie(url, cookie, HTTP::Cookie::Source::Http, partition_context, HTTP::Cookie::SameSiteContext::same_site());
    };

    set_cookie("embedded"sv, first_top_level_site);
    set_cookie("first-party"sv, widget_site);
    set_cookie("nested"sv, widget_site_with_cross_site_ancestor);

    EXPECT_EQ(jar->get_cookie(url, HTTP::Cookie::Source::Http, first_top_level_site, HTTP::Cookie::SameSiteContext::same_site()), "embedded=1"_string);
    EXPECT_EQ(jar->get_cookie(url, HTTP::Cookie::Source::Http, second_top_level_site, HTTP::Cookie::SameSiteContext::same_site()), String {});
    EXPECT_EQ(jar->get_cookie(url, HTTP::Cookie::Source::Http, widget_site, HTTP::Cookie::SameSiteContext::same_site()), "first-party=1"_string);

    // A context with a cross-site ancestor is third-party even under a top-level document of its own site.
    EXPECT_EQ(jar->get_cookie(url, HTTP::Cookie::Source::Http, widget_site_with_cross_site_ancestor, HTTP::Cookie::SameSiteContext::same_site()), "nested=1"_string);

    // A context of nothing is a first-party context, as for the UI process's own requests.
    EXPECT_EQ(jar->get_cookie(url, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site()), "first-party=1"_string);

    // A WebSocket handshake to the widget's site is a first-party request under the widget's top-level documents.
    EXPECT_EQ(jar->get_cookie(parse_url("wss://widget.example/"sv), HTTP::Cookie::Source::Http, widget_site, HTTP::Cookie::SameSiteContext::same_site()), "first-party=1"_string);

    auto cookies = jar->get_all_cookies();
    EXPECT_EQ(cookies.size(), 3uz);
    for (auto const& cookie : cookies) {
        if (cookie.name == "embedded"sv)
            EXPECT_EQ(cookie.partition_key, "https://first.example"_utf16);
        else if (cookie.name == "nested"sv)
            EXPECT_EQ(cookie.partition_key, "https://widget.example"_utf16);
        else
            EXPECT(cookie.partition_key.is_empty());
    }
}

TEST_CASE(host_only_cookie_is_stored_apart_from_domain_cookie_for_same_host)
{
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(WebView::CookieJar::migrate_schema(*database)), Database::MigrationOutcome::Success);

    auto url = parse_url("https://www.example.com/"sv);
    auto set_cookie = [&](WebView::CookieJar& jar, StringView value, Optional<String> domain) {
        HTTP::Cookie::ParsedCookie cookie {
            .name = "a"_string,
            .value = MUST(String::from_utf8(value)),
            .expiry_time_from_expires_attribute = UnixDateTime::now() + AK::Duration::from_seconds(3600),
            .domain = move(domain),
            .path = "/"_string,
        };
        jar.set_cookie(url, cookie, HTTP::Cookie::Source::NonHttp, {}, HTTP::Cookie::SameSiteContext::same_site());
    };
    auto values = [](WebView::CookieJar& jar) {
        Vector<String> values;
        for (auto const& cookie : jar.get_all_cookies())
            values.append(cookie.value);
        quick_sort(values);
        return values;
    };

    {
        auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));
        set_cookie(*jar, "domain"sv, "www.example.com"_string);
        set_cookie(*jar, "host-only"sv, {});
        EXPECT_EQ(values(*jar), (Vector { "domain"_string, "host-only"_string }));
    }

    auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));
    EXPECT_EQ(values(*jar), (Vector { "domain"_string, "host-only"_string }));

    HTTP::Cookie::ParsedCookie expired_cookie {
        .name = "a"_string,
        .value = {},
        .expiry_time_from_expires_attribute = UnixDateTime::earliest(),
        .domain = "www.example.com"_string,
        .path = "/"_string,
    };
    jar->set_cookie(url, expired_cookie, HTTP::Cookie::Source::NonHttp, {}, HTTP::Cookie::SameSiteContext::same_site());
    EXPECT_EQ(values(*jar), Vector { "host-only"_string });
}

TEST_CASE(expire_cookies_accessed_since_expires_every_cookie)
{
    auto url = parse_url("https://example.com/"sv);

    // These counts put the cookie table on and around its growth thresholds.
    for (size_t cookie_count : { 4uz, 5uz, 6uz, 11uz, 22uz }) {
        auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
        EXPECT_EQ(TRY_OR_FAIL(WebView::CookieJar::migrate_schema(*database)), Database::MigrationOutcome::Success);

        {
            auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));

            for (size_t i = 0; i < cookie_count; ++i) {
                HTTP::Cookie::ParsedCookie cookie {
                    .name = MUST(String::formatted("cookie{}", i)),
                    .value = "1"_string,
                    .expiry_time_from_expires_attribute = UnixDateTime::now() + AK::Duration::from_seconds(3600),
                    .path = "/"_string,
                };
                jar->set_cookie(url, cookie, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());
            }
        }

        {
            auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));
            EXPECT_EQ(jar->get_all_cookies().size(), cookie_count);

            TRY_OR_FAIL(database->execute_raw("PRAGMA query_only = ON;"));
            EXPECT(jar->expire_cookies_accessed_since(UnixDateTime::earliest()).is_error());
            EXPECT_EQ(jar->get_all_cookies().size(), cookie_count);

            TRY_OR_FAIL(database->execute_raw("PRAGMA query_only = OFF;"));
            TRY_OR_FAIL(jar->expire_cookies_accessed_since(UnixDateTime::earliest()));
            auto reopened = TRY_OR_FAIL(WebView::CookieJar::create(*database));
            EXPECT(reopened->get_all_cookies().is_empty());
            EXPECT(jar->get_all_cookies().is_empty());
        }

        // The expired cookies must also be gone from the database.
        auto jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));
        EXPECT(jar->get_all_cookies().is_empty());
    }
}

TEST_CASE(time_offset_expires_only_the_cookies_of_its_host)
{
    auto jar = WebView::CookieJar::create();
    auto set_cookie = [&](StringView url_string, StringView cookie_string) {
        auto url = parse_url(url_string);
        auto cookie = HTTP::Cookie::parse_cookie(url, cookie_string).release_value();
        jar->set_cookie(url, cookie, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());
    };
    set_cookie("https://one.example.com/"sv, "host=1; Max-Age=5"sv);
    set_cookie("https://one.example.com/"sv, "domain=1; Max-Age=5; Domain=example.com"sv);
    set_cookie("https://one.example.com/"sv, "long=1; Max-Age=3600"sv);
    set_cookie("https://two.example.com/"sv, "sibling=1; Max-Age=5"sv);
    set_cookie("https://example.com/"sv, "parent=1; Max-Age=5"sv);
    set_cookie("https://example.org/"sv, "other=1; Max-Age=5"sv);

    jar->expire_cookies_with_time_offset("one.example.com"sv, AK::Duration::from_seconds(10));

    Vector<String> names;
    for (auto const& cookie : jar->get_all_cookies())
        names.append(cookie.name);
    quick_sort(names);
    EXPECT_EQ(names, (Vector { "long"_string, "other"_string, "parent"_string, "sibling"_string }));
}

TEST_CASE(cookies_are_sent_in_the_order_they_were_set)
{
    auto jar = WebView::CookieJar::create();
    auto url = parse_url("https://example.com/"sv);
    auto same_site = HTTP::Cookie::SameSiteContext::same_site();
    StringBuilder expected;
    for (size_t i = 0; i < 500; ++i) {
        auto cookie = ByteString::formatted("name{}=1", i);
        jar->set_cookie(url, HTTP::Cookie::parse_cookie(url, cookie).release_value(), HTTP::Cookie::Source::Http, {}, same_site);
        expected.appendff("{}{}", i == 0 ? ""sv : "; "sv, cookie);
    }
    EXPECT_EQ(jar->get_cookie(url, HTTP::Cookie::Source::Http, {}, same_site), expected.string_view());
}
