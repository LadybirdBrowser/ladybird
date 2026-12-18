/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/AuthenticationStore.h>

static URL::URL url(StringView input)
{
    return URL::Parser::basic_parse(input).release_value();
}

static constexpr auto USER_PASSWORD = "Basic dXNlcjpwYXNzd29yZA=="sv;
static constexpr auto OTHER_SECRET = "Basic b3RoZXI6c2VjcmV0"sv;

static WebView::AuthenticationStore::Credentials user_password()
{
    return { "user"sv, "password"sv };
}

static Optional<ByteString> value_of(Optional<WebView::AuthenticationStore::Authorization> const& authorization)
{
    return authorization.map([](auto const& authorization) { return authorization.value; });
}

TEST_CASE(protection_space_is_the_directory_and_below)
{
    WebView::AuthenticationStore store;
    auto site = "https://example.com"_utf16;
    store.set_credentials(site, url("https://example.com/app/index.html"sv), "realm"sv, user_password());

    EXPECT_EQ(value_of(store.authorization_for_url(site, url("https://example.com/app/other.html?query"sv))), USER_PASSWORD);
    EXPECT_EQ(value_of(store.authorization_for_url(site, url("https://example.com/app/deeper/page.html"sv))), USER_PASSWORD);
    EXPECT(!store.authorization_for_url(site, url("https://example.com/"sv)).has_value());
    EXPECT(!store.authorization_for_url(site, url("https://example.com/application"sv)).has_value());
    EXPECT(!store.authorization_for_url(site, url("https://example.com:8443/app/index.html"sv)).has_value());
    EXPECT(!store.authorization_for_url(site, url("http://example.com/app/index.html"sv)).has_value());
    EXPECT(!store.authorization_for_url("https://other.example"_utf16, url("https://example.com/app/index.html"sv)).has_value());
}

TEST_CASE(a_realm_grows_by_the_directories_it_is_used_in)
{
    WebView::AuthenticationStore store;
    auto site = "https://example.com"_utf16;
    auto entry = store.set_credentials(site, url("https://example.com/app/index.html"sv), "realm"sv, user_password());

    EXPECT(!store.authorization_for_url(site, url("https://example.com/static/style.css"sv)).has_value());
    EXPECT(!store.authorization_for_entry("https://other.example"_utf16, url("https://example.com/static/style.css"sv), entry).has_value());
    EXPECT(!store.authorization_for_entry(site, url("https://other.example/static/style.css"sv), entry).has_value());
    EXPECT_EQ(value_of(store.authorization_for_entry(site, url("https://example.com/static/style.css"sv), entry)), USER_PASSWORD);
    EXPECT_EQ(value_of(store.authorization_for_url(site, url("https://example.com/static/script.js"sv))), USER_PASSWORD);
}

TEST_CASE(a_realm_keeps_the_directories_it_was_last_used_in)
{
    WebView::AuthenticationStore store;
    auto site = "https://example.com"_utf16;
    auto entry = store.set_credentials(site, url("https://example.com/first/index.html"sv), "realm"sv, user_password());
    for (size_t i = 0; i < 16; ++i)
        EXPECT(store.authorization_for_entry(site, url(ByteString::formatted("https://example.com/{}/index.html", i)), entry).has_value());

    EXPECT(!store.authorization_for_url(site, url("https://example.com/first/other.html"sv)).has_value());
    EXPECT(store.authorization_for_url(site, url("https://example.com/0/other.html"sv)).has_value());
    EXPECT(store.authorization_for_url(site, url("https://example.com/15/other.html"sv)).has_value());
}

TEST_CASE(the_closest_directory_wins)
{
    WebView::AuthenticationStore store;
    auto site = "https://example.com"_utf16;
    store.set_credentials(site, url("https://example.com/"sv), "outer"sv, user_password());
    store.set_credentials(site, url("https://example.com/inner/page"sv), "inner"sv, { "other"sv, "secret"sv });

    auto outer = store.authorization_for_url(site, url("https://example.com/page"sv));
    auto inner = store.authorization_for_url(site, url("https://example.com/inner/deeper/page"sv));
    EXPECT_EQ(value_of(outer), USER_PASSWORD);
    EXPECT_EQ(value_of(inner), OTHER_SECRET);
    EXPECT_NE(outer->entry, inner->entry);
}

TEST_CASE(a_directory_is_of_the_realm_that_was_last_used_in_it)
{
    WebView::AuthenticationStore store;
    auto site = "https://example.com"_utf16;
    auto page = url("https://example.com/app/page"sv);
    store.set_credentials(site, page, "first"sv, user_password());
    EXPECT_EQ(value_of(store.authorization_for_url(site, page)), USER_PASSWORD);

    store.set_credentials(site, page, "second"sv, { "other"sv, "secret"sv });
    EXPECT_EQ(value_of(store.authorization_for_url(site, page)), OTHER_SECRET);

    auto outer_entry = store.set_credentials(site, url("https://example.com/"sv), "outer"sv, user_password());
    EXPECT_EQ(value_of(store.authorization_for_url(site, page)), OTHER_SECRET);
    EXPECT_EQ(value_of(store.authorization_for_entry(site, page, outer_entry)), USER_PASSWORD);
    EXPECT_EQ(value_of(store.authorization_for_url(site, page)), USER_PASSWORD);

    auto other_page = url("https://other.example/app/page"sv);
    store.set_credentials(site, other_page, "third"sv, { "other"sv, "secret"sv });
    EXPECT_EQ(value_of(store.authorization_for_url(site, page)), USER_PASSWORD);
    EXPECT_EQ(value_of(store.authorization_for_url(site, other_page)), OTHER_SECRET);
}

TEST_CASE(a_realm_keeps_the_directories_around_one_that_another_realm_takes)
{
    WebView::AuthenticationStore store;
    auto site = "https://example.com"_utf16;
    auto outer_entry = store.set_credentials(site, url("https://example.com/"sv), "outer"sv, user_password());
    store.set_credentials(site, url("https://example.com/team/page"sv), "team"sv, { "other"sv, "secret"sv });

    EXPECT_EQ(value_of(store.authorization_for_entry(site, url("https://example.com/team/special/page"sv), outer_entry)), USER_PASSWORD);
    EXPECT_EQ(value_of(store.authorization_for_url(site, url("https://example.com/team/special/other"sv))), USER_PASSWORD);
    EXPECT_EQ(value_of(store.authorization_for_url(site, url("https://example.com/team/other/page"sv))), OTHER_SECRET);
    EXPECT_EQ(value_of(store.authorization_for_url(site, url("https://example.com/team/page"sv))), OTHER_SECRET);
}

TEST_CASE(a_site_with_many_entries_loses_its_own_oldest_entry)
{
    WebView::AuthenticationStore store;
    auto site = "https://example.com"_utf16;
    auto other_site = "https://other.example"_utf16;
    auto other_page = url("https://other.example/page"sv);
    store.set_credentials(other_site, other_page, "realm"sv, user_password());

    auto page = url("https://example.com/page"sv);
    for (size_t i = 0; i < 40; ++i)
        store.set_credentials(site, page, ByteString::number(i), user_password());

    EXPECT(!store.entry_for_realm(site, page, "0"sv).has_value());
    EXPECT(!store.entry_for_realm(site, page, "7"sv).has_value());
    EXPECT(store.entry_for_realm(site, page, "8"sv).has_value());
    EXPECT(store.entry_for_realm(site, page, "39"sv).has_value());
    EXPECT(store.entry_for_realm(other_site, other_page, "realm"sv).has_value());
}

TEST_CASE(a_rejected_entry_is_removed)
{
    WebView::AuthenticationStore store;
    auto site = "https://example.com"_utf16;
    auto page = url("https://example.com/page"sv);
    auto entry = store.set_credentials(site, page, "realm"sv, user_password());

    EXPECT_EQ(store.entry_for_realm(site, page, "realm"sv), entry);
    EXPECT_EQ(store.authorization_for_url(site, page)->entry, entry);
    EXPECT(!store.entry_for_realm(site, page, "other"sv).has_value());

    store.remove_rejected_entry(site, page, "other"sv, entry);
    store.remove_rejected_entry("https://other.example"_utf16, page, "realm"sv, entry);
    EXPECT_EQ(store.entry_for_realm(site, page, "realm"sv), entry);

    store.remove_rejected_entry(site, page, "realm"sv, entry);
    EXPECT(!store.entry_for_realm(site, page, "realm"sv).has_value());
    EXPECT(!store.authorization_for_url(site, page).has_value());
}

TEST_CASE(replaced_credentials_outlive_a_rejection_of_the_old_ones)
{
    WebView::AuthenticationStore store;
    auto site = "https://example.com"_utf16;
    auto page = url("https://example.com/page"sv);
    auto old_entry = store.set_credentials(site, page, "realm"sv, user_password());
    EXPECT_EQ(store.set_credentials(site, page, "realm"sv, user_password()), old_entry);

    auto new_entry = store.set_credentials(site, page, "realm"sv, { "other"sv, "secret"sv });
    EXPECT_NE(new_entry, old_entry);
    EXPECT(!store.authorization_for_entry(site, page, old_entry).has_value());
    EXPECT_EQ(value_of(store.authorization_for_entry(site, page, new_entry)), OTHER_SECRET);
    store.remove_rejected_entry(site, page, "realm"sv, old_entry);
    EXPECT_EQ(store.entry_for_realm(site, page, "realm"sv), new_entry);
    EXPECT_EQ(value_of(store.authorization_for_url(site, page)), OTHER_SECRET);
}

TEST_CASE(entries_are_removed_by_when_they_were_created)
{
    WebView::AuthenticationStore store;
    auto site = "https://example.com"_utf16;
    auto page = url("https://example.com/page"sv);
    store.set_credentials(site, page, "realm"sv, user_password());

    store.remove_entries_created_since(UnixDateTime::now() + AK::Duration::from_seconds(60));
    EXPECT_EQ(value_of(store.authorization_for_url(site, page)), USER_PASSWORD);
    store.remove_entries_created_since(UnixDateTime::earliest());
    EXPECT(!store.authorization_for_url(site, page).has_value());
}
