/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Manuel Zahariev <manuel@duck.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibCore/Directory.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebCommon/WebView/HostDisplay.h>
#include <LibWebView/Autocomplete.h>
#include <LibWebView/AutocompleteMuxer.h>
#include <LibWebView/ExternalURLHandler.h>
#include <LibWebView/SearchEngine.h>
#include <LibWebView/URL.h>

static WebView::SearchEngine s_test_engine {
    .name = "Test"_string,
    .query_url = "https://ecosia.org/search?q=%s"_string
};

static void compare_url_parts(StringView url, WebView::URLParts const& expected)
{
    auto result = WebView::break_url_into_parts(url);
    VERIFY(result.has_value());

    EXPECT_EQ(result->scheme_and_subdomain, expected.scheme_and_subdomain);
    EXPECT_EQ(result->effective_tld_plus_one, expected.effective_tld_plus_one);
    EXPECT_EQ(result->remainder, expected.remainder);
}

static bool is_sanitized_url_the_same(StringView url)
{
    auto sanitized_url = WebView::sanitize_url(url);
    if (!sanitized_url.has_value())
        return false;
    return sanitized_url->to_string() == url;
}

static void expect_url_equals_sanitized_url(StringView test_url, StringView url, WebView::AppendTLD append_tld = WebView::AppendTLD::No)
{
    auto sanitized_url = WebView::sanitize_url(url, s_test_engine, append_tld);

    EXPECT(sanitized_url.has_value());
    EXPECT_EQ(sanitized_url->to_string(), test_url);
}

static void expect_search_url_equals_sanitized_url(StringView url)
{
    auto search_url = s_test_engine.format_search_query_for_navigation(url);
    auto sanitized_url = WebView::sanitize_url(url, s_test_engine);

    EXPECT(sanitized_url.has_value());
    EXPECT_EQ(sanitized_url->to_string(), search_url);
}

static void expect_location_looks_like_url(StringView location, WebView::AppendTLD append_tld = WebView::AppendTLD::No)
{
    EXPECT(WebView::location_looks_like_url(location, append_tld));
}

static void expect_location_does_not_look_like_url(StringView location, WebView::AppendTLD append_tld = WebView::AppendTLD::No)
{
    EXPECT(!WebView::location_looks_like_url(location, append_tld));
}

static void expect_user_input_classification(StringView input, WebView::UserInputClassification expected_classification, Optional<StringView> expected_url = {})
{
    auto classified_input = WebView::classify_user_input(input);
    EXPECT_EQ(classified_input.classification, expected_classification);
    EXPECT_EQ(classified_input.url.has_value(), expected_url.has_value());
    if (expected_url.has_value())
        EXPECT_EQ(classified_input.url->to_string(), *expected_url);
}

static void expect_context_menu_text_url(StringView text, StringView expected_url)
{
    auto url = WebView::url_from_text(text);
    EXPECT(url.has_value());
    EXPECT_EQ(url->to_string(), expected_url);
}

static void expect_context_menu_text_not_url(StringView text)
{
    EXPECT(!WebView::url_from_text(text).has_value());
}

static WebView::AutocompleteSuggestion typed_text_row(StringView text)
{
    WebView::AutocompleteSuggestion row;
    row.source = WebView::AutocompleteSuggestionSource::LiteralURL;
    row.text = MUST(String::from_utf8(text));
    return row;
}

static bool autocomplete_rows_go_to_the_same_place(StringView left, StringView right)
{
    auto right_row = typed_text_row(right);
    return WebView::index_of_suggestion_with_same_destination(typed_text_row(left), { &right_row, 1 }).has_value();
}

static void expect_autocomplete_urls_match(StringView left, StringView right)
{
    EXPECT(autocomplete_rows_go_to_the_same_place(left, right));
}

static void expect_autocomplete_urls_do_not_match(StringView left, StringView right)
{
    EXPECT(!autocomplete_rows_go_to_the_same_place(left, right));
}

static void expect_autocomplete_url_can_complete(StringView query, StringView suggestion)
{
    EXPECT(WebView::autocomplete_url_can_complete(query, suggestion));
}

static void expect_autocomplete_url_cannot_complete(StringView query, StringView suggestion)
{
    EXPECT(!WebView::autocomplete_url_can_complete(query, suggestion));
}

static void expect_url_for_display(StringView expected, StringView url)
{
    auto parsed_url = URL::create_with_url_or_path(url);
    VERIFY(parsed_url.has_value());
    EXPECT_EQ(WebView::url_for_display(*parsed_url), expected);
}

TEST_CASE(invalid_url)
{
    EXPECT(!WebView::break_url_into_parts(""sv).has_value());
    EXPECT(!WebView::break_url_into_parts(":"sv).has_value());
    EXPECT(!WebView::break_url_into_parts(":/"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("://"sv).has_value());

    EXPECT(!WebView::break_url_into_parts("/"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("//"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("/h"sv).has_value());

    EXPECT(!WebView::break_url_into_parts("f"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("fi"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("fil"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("file"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("file:"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("file:/"sv).has_value());

    EXPECT(!WebView::break_url_into_parts("h"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("ht"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("htt"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("http"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("http:"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("http:/"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("http://"sv).has_value());

    EXPECT(!WebView::break_url_into_parts("https"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("https:"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("https:/"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("https://"sv).has_value());

    EXPECT(!WebView::break_url_into_parts("a"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("ab"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("abo"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("abou"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("about"sv).has_value());

    EXPECT(!WebView::break_url_into_parts("d"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("da"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("dat"sv).has_value());
    EXPECT(!WebView::break_url_into_parts("data"sv).has_value());
}

TEST_CASE(file_url)
{
    compare_url_parts("file://"sv, { "file://"sv, ""sv, {} });
    compare_url_parts("file://a"sv, { "file://"sv, "a"sv, {} });
    compare_url_parts("file:///a"sv, { "file://"sv, "/a"sv, {} });
    compare_url_parts("file:///abc"sv, { "file://"sv, "/abc"sv, {} });
}

TEST_CASE(http_url)
{
    compare_url_parts("http://a"sv, { "http://"sv, "a"sv, {} });
    compare_url_parts("http://abc"sv, { "http://"sv, "abc"sv, {} });
    compare_url_parts("http://com"sv, { "http://"sv, "com"sv, {} });
    compare_url_parts("http://abc."sv, { "http://"sv, "abc."sv, {} });
    compare_url_parts("http://abc.c"sv, { "http://"sv, "abc.c"sv, {} });
    compare_url_parts("http://abc.com"sv, { "http://"sv, "abc.com"sv, {} });
    compare_url_parts("http://abc.com."sv, { "http://"sv, "abc.com."sv, {} });
    compare_url_parts("http://abc.com."sv, { "http://"sv, "abc.com."sv, {} });
    compare_url_parts("http://abc.com.org"sv, { "http://abc."sv, "com.org"sv, {} });
    compare_url_parts("http://abc.com.org.gov"sv, { "http://abc.com."sv, "org.gov"sv, {} });

    compare_url_parts("http://abc/path"sv, { "http://"sv, "abc"sv, "/path"sv });
    compare_url_parts("http://abc#anchor"sv, { "http://"sv, "abc"sv, "#anchor"sv });
    compare_url_parts("http://abc?query"sv, { "http://"sv, "abc"sv, "?query"sv });

    compare_url_parts("http://abc.def.com"sv, { "http://abc."sv, "def.com"sv, {} });
    compare_url_parts("http://abc.def.com/path"sv, { "http://abc."sv, "def.com"sv, "/path"sv });
    compare_url_parts("http://abc.def.com#anchor"sv, { "http://abc."sv, "def.com"sv, "#anchor"sv });
    compare_url_parts("http://abc.def.com?query"sv, { "http://abc."sv, "def.com"sv, "?query"sv });

    compare_url_parts("http://ABC.DEF.COM"sv, { "http://ABC."sv, "DEF.COM"sv, {} });
    compare_url_parts("http://abc.bücher.de/pfad"sv, { "http://abc."sv, "bücher.de"sv, "/pfad"sv });
    compare_url_parts("http://abc.пример.рф/путь"sv, { "http://abc."sv, "пример.рф"sv, "/путь"sv });
    compare_url_parts("http://рф"sv, { "http://"sv, "рф"sv, {} });

    compare_url_parts("http://abc.def\u3002com/path"sv, { "http://abc."sv, "def\u3002com"sv, "/path"sv });
    compare_url_parts("http://abc\uFF0Edef.com"sv, { "http://abc\uFF0E"sv, "def.com"sv, {} });
    compare_url_parts("http://abc\uFF61def\uFF61co\uFF61uk"sv, { "http://abc\uFF61"sv, "def\uFF61co\uFF61uk"sv, {} });
    compare_url_parts("http://abc.def.com\u3002"sv, { "http://abc."sv, "def.com\u3002"sv, {} });

    compare_url_parts("http://abc.def%2Ecom/path"sv, { "http://abc."sv, "def%2Ecom"sv, "/path"sv });
    compare_url_parts("http://abc%2edef.co%2Euk"sv, { "http://abc%2e"sv, "def.co%2Euk"sv, {} });
    compare_url_parts("http://abc.def.com%2E"sv, { "http://abc."sv, "def.com%2E"sv, {} });

    compare_url_parts("http://abc.def...com"sv, { "http://abc."sv, "def...com"sv, {} });
    compare_url_parts("http://abc.def%2E\u3002\uFF0E\uFF61com/path"sv, { "http://abc."sv, "def%2E\u3002\uFF0E\uFF61com"sv, "/path"sv });
    compare_url_parts("http://...com"sv, { "http://"sv, "...com"sv, {} });
}

TEST_CASE(about_url)
{
    compare_url_parts("about:"sv, { "about:"sv, {}, {} });
    compare_url_parts("about:a"sv, { "about:"sv, "a"sv, {} });
    compare_url_parts("about:ab"sv, { "about:"sv, "ab"sv, {} });
    compare_url_parts("about:abc"sv, { "about:"sv, "abc"sv, {} });
    compare_url_parts("about:abc/def"sv, { "about:"sv, "abc/def"sv, {} });

    EXPECT(!is_sanitized_url_the_same("about"sv));
    EXPECT(!is_sanitized_url_the_same("about blabla:"sv));
    EXPECT(!is_sanitized_url_the_same("blabla about:"sv));

    EXPECT(is_sanitized_url_the_same("about:about"sv));
    EXPECT(is_sanitized_url_the_same("about:version"sv));
}

TEST_CASE(data_url)
{
    compare_url_parts("data:"sv, { "data:"sv, {}, {} });
    compare_url_parts("data:a"sv, { "data:"sv, "a"sv, {} });
    compare_url_parts("data:ab"sv, { "data:"sv, "ab"sv, {} });
    compare_url_parts("data:abc"sv, { "data:"sv, "abc"sv, {} });
    compare_url_parts("data:abc/def"sv, { "data:"sv, "abc/def"sv, {} });

    EXPECT(is_sanitized_url_the_same("data:text/html"sv));

    EXPECT(!is_sanitized_url_the_same("data text/html"sv));
    EXPECT(!is_sanitized_url_the_same("text/html data:"sv));
}

TEST_CASE(url_for_display)
{
    expect_url_for_display("example.com"sv, "https://example.com/"sv);
    expect_url_for_display("example.com/path?query#fragment"sv, "http://www.example.com/path?query#fragment"sv);
    expect_url_for_display("example.com/path/"sv, "https://www.example.com/path/"sv);
    expect_url_for_display("example.com/?query#fragment"sv, "http://www.example.com/?query#fragment"sv);
    expect_url_for_display("user:password@example.com/path"sv, "https://user:password@www.example.com/path"sv);

    expect_url_for_display("zh.wikipedia.org/wiki/汉语"sv, "https://zh.wikipedia.org/wiki/%E6%B1%89%E8%AF%AD"sv);
    expect_url_for_display("example.com/search?q=café#café"sv, "https://example.com/search?q=caf%C3%A9#caf%C3%A9"sv);
    expect_url_for_display("example.com/😀"sv, "https://example.com/%F0%9F%98%80"sv);
    expect_url_for_display("example.com/Ω"sv, "https://example.com/%ce%a9"sv);

    expect_url_for_display("bücher.de/straße"sv, "https://www.xn--bcher-kva.de/stra%C3%9Fe"sv);
    expect_url_for_display("user@例え.jp:8080"sv, "https://user@xn--r8jz45g.jp:8080/"sv);
    expect_url_for_display("xn--80ak6aa92e.com"sv, "https://xn--80ak6aa92e.com/"sv);

    // An address that would start with right-to-left text keeps its scheme.
    expect_url_for_display("example.com/مرحبا"sv, "https://www.example.com/%D9%85%D8%B1%D8%AD%D8%A8%D8%A7"sv);
    expect_url_for_display("http://127.0.0.1/مرحبا"sv, "http://127.0.0.1/%D9%85%D8%B1%D8%AD%D8%A8%D8%A7"sv);
    expect_url_for_display("https://[::1]:8080/שלום"sv, "https://[::1]:8080/%D7%A9%D7%9C%D7%95%D7%9D"sv);
    expect_url_for_display("https://مثال.example.com/مرحبا"sv, "https://xn--mgbh0fb.example.com/%D9%85%D8%B1%D8%AD%D8%A8%D8%A7"sv);

    // Right-to-left text after a host that ends in right-to-left text stays encoded.
    expect_url_for_display("https://مثال.مصر/%D9%85%D8%B1%D8%AD%D8%A8%D8%A7"sv, "https://xn--mgbh0fb.xn--wgbh1c/%D9%85%D8%B1%D8%AD%D8%A8%D8%A7"sv);
    expect_url_for_display("https://דוגמה.קום/%D7%A9%D7%9C%D7%95%D7%9D.%D7%A7%D7%95%D7%9D"sv, "https://xn--6dbbec0c.xn--9dbq2a/%D7%A9%D7%9C%D7%95%D7%9D.%D7%A7%D7%95%D7%9D"sv);
    expect_url_for_display("https://مثال.مصر:8080/2024/%D9%85?q=%E6%B1%89#%C3%A9"sv, "https://xn--mgbh0fb.xn--wgbh1c:8080/2024/%D9%85?q=%E6%B1%89#%C3%A9"sv);
    expect_url_for_display("https://مثال.مصر/?%D9%85"sv, "https://xn--mgbh0fb.xn--wgbh1c/?%D9%85"sv);
    expect_url_for_display("https://مثال.مصر/path/مرحبا"sv, "https://xn--mgbh0fb.xn--wgbh1c/path/%D9%85%D8%B1%D8%AD%D8%A8%D8%A7"sv);
    expect_url_for_display("https://مثال.مصر/汉"sv, "https://xn--mgbh0fb.xn--wgbh1c/%E6%B1%89"sv);

    expect_url_for_display("example.com/%41%2F%20?q=汉#%25"sv, "https://example.com/%41%2F%20?q=%E6%B1%89#%25"sv);

    // Text that is not UTF-8 stays encoded.
    expect_url_for_display("example.com/a%E6%B1b"sv, "https://example.com/a%E6%B1b"sv);
    expect_url_for_display("example.com/%E6%B1"sv, "https://example.com/%E6%B1"sv);
    expect_url_for_display("example.com/%C0%AF"sv, "https://example.com/%C0%AF"sv);
    expect_url_for_display("example.com/%ED%A0%80"sv, "https://example.com/%ED%A0%80"sv);
    expect_url_for_display("example.com/%B5%E7é"sv, "https://example.com/%B5%E7%C3%A9"sv);

    // Text that would be invisible, or that could mislead, stays encoded.
    expect_url_for_display("example.com/a%C2%A0b"sv, "https://example.com/a%C2%A0b"sv);
    expect_url_for_display("example.com/a%E2%80%AEb"sv, "https://example.com/a%E2%80%AEb"sv);
    expect_url_for_display("example.com/a%EF%B8%8Fb"sv, "https://example.com/a%EF%B8%8Fb"sv);
    expect_url_for_display("example.com/a%E2%A0%80b"sv, "https://example.com/a%E2%A0%80b"sv);
    expect_url_for_display("example.com/%F0%9F%94%92"sv, "https://example.com/%F0%9F%94%92"sv);

    expect_url_for_display("about:version"sv, "about:version"sv);
    expect_url_for_display("data:text/html,Hello"sv, "data:text/html,Hello"sv);
    expect_url_for_display("file:///tmp/index.html"sv, "file:///tmp/index.html"sv);
}

TEST_CASE(url_for_editing)
{
    auto expect_url_for_editing = [](StringView expected, StringView url) {
        auto parsed_url = URL::create_with_url_or_path(url);
        VERIFY(parsed_url.has_value());
        EXPECT_EQ(WebView::url_for_editing(*parsed_url), expected);
    };

    expect_url_for_editing("https://www.example.com/"sv, "https://www.example.com/"sv);
    expect_url_for_editing("http://user:password@www.example.com:8080/path?query#fragment"sv, "http://user:password@www.example.com:8080/path?query#fragment"sv);
    expect_url_for_editing("https://zh.wikipedia.org/wiki/汉语?q=汉#语"sv, "https://zh.wikipedia.org/wiki/%E6%B1%89%E8%AF%AD?q=%E6%B1%89#%E8%AF%AD"sv);
    expect_url_for_editing("https://example.com/%41%20%E2%80%AE"sv, "https://example.com/%41%20%E2%80%AE"sv);
    expect_url_for_editing("https://us%C3%A9r@example.com/"sv, "https://us%C3%A9r@example.com/"sv);
    expect_url_for_editing("https://www.bücher.de/straße"sv, "https://www.xn--bcher-kva.de/stra%C3%9Fe"sv);
    expect_url_for_editing("https://مثال.مصر/%D9%85%D8%B1%D8%AD%D8%A8%D8%A7"sv, "https://xn--mgbh0fb.xn--wgbh1c/%D9%85%D8%B1%D8%AD%D8%A8%D8%A7"sv);
    expect_url_for_editing("https://مثال.example.com/مرحبا"sv, "https://xn--mgbh0fb.example.com/%D9%85%D8%B1%D8%AD%D8%A8%D8%A7"sv);

    expect_url_for_editing("file:///tmp/文档.html"sv, "file:///tmp/%E6%96%87%E6%A1%A3.html"sv);
    expect_url_for_editing("about:version"sv, "about:version"sv);
    expect_url_for_editing("data:text/plain,%C3%A9"sv, "data:text/plain,%C3%A9"sv);
}

TEST_CASE(location_to_search_or_url)
{
    expect_search_url_equals_sanitized_url("hello"sv); // Search.
    expect_search_url_equals_sanitized_url("hello world"sv);
    expect_search_url_equals_sanitized_url("\"example.org\""sv);
    expect_search_url_equals_sanitized_url("\"example.org"sv);
    expect_search_url_equals_sanitized_url("\"http://example.org\""sv);
    expect_search_url_equals_sanitized_url("example.org hello"sv);
    expect_search_url_equals_sanitized_url("http://example.org and example sites"sv);
    expect_search_url_equals_sanitized_url("ftp://example.org"sv);
    expect_search_url_equals_sanitized_url("https://exa\"mple.com/what"sv);

    // If it can feed create_with_url_or_path -- it is a url.
    expect_url_equals_sanitized_url("https://example.com/%20some%20cool%20page"sv, "https://example.com/ some cool page"sv);
    expect_url_equals_sanitized_url("https://example.com/some%20cool%20page"sv, "https://example.com/some cool page"sv);
    expect_url_equals_sanitized_url("https://example.com/%22what%22"sv, "https://example.com/\"what\""sv);

    expect_url_equals_sanitized_url("https://example.org/"sv, "example.org"sv);           // Valid domain.
    expect_url_equals_sanitized_url("https://example.abc/"sv, "example.abc"sv);           // .abc is a recognized TLD.
    expect_url_equals_sanitized_url("http://example.test/path"sv, "example.test/path"sv); // Reserved TLDs get the http guess below.
    expect_url_equals_sanitized_url("http://example.example/path"sv, "example.example/path"sv);
    expect_url_equals_sanitized_url("http://example.invalid/path"sv, "example.invalid/path"sv);
    expect_url_equals_sanitized_url("http://example.localhost/path"sv, "example.localhost/path"sv); // .localhost names get the http guess below.

    expect_search_url_equals_sanitized_url("example.def"sv); // Invalid domain but no scheme: search (Like Firefox or Chrome).

    expect_url_equals_sanitized_url("https://example.org/"sv, "https://example.org"sv); // Scheme.
    // Respect the user if the url has a valid scheme but not a public suffix (.def is not a recognized TLD).
    expect_url_equals_sanitized_url("https://example.def/"sv, "https://example.def"sv);

    // Respect localhost, and guess http (not https) for it: loopback and localhost hosts can't generally obtain
    // publicly-trusted TLS cert — and their traffic never leaves the machine.
    expect_url_equals_sanitized_url("http://localhost/"sv, "localhost"sv);
    expect_url_equals_sanitized_url("http://localhost:8000/"sv, "localhost:8000"sv);
    expect_url_equals_sanitized_url("http://localhost/hello"sv, "localhost/hello"sv);
    expect_url_equals_sanitized_url("http://localhost/hello.world"sv, "localhost/hello.world"sv);
    expect_url_equals_sanitized_url("http://localhost/hello.world?query=123"sv, "localhost/hello.world?query=123"sv);
    expect_url_equals_sanitized_url("http://127.0.0.1/"sv, "127.0.0.1"sv);
    expect_url_equals_sanitized_url("http://127.0.0.1:8000/"sv, "127.0.0.1:8000"sv);
    expect_url_equals_sanitized_url("http://[::1]/"sv, "::1"sv); // A bare IPv6 address gets bracketed.
    expect_url_equals_sanitized_url("http://[::1]:8000/"sv, "[::1]:8000"sv);
    expect_url_equals_sanitized_url("http://0.0.0.0:8000/"sv, "0.0.0.0:8000"sv); // The unspecified address reaches loopback in practice.

    // Numbers that the URL parser would read as abbreviated IPv4 addresses are searched for instead.
    expect_search_url_equals_sanitized_url("127"sv);
    expect_search_url_equals_sanitized_url("2026"sv);
    expect_search_url_equals_sanitized_url("1.5"sv);

    // Private-use and link-local addresses also get the http guess. Like loopback hosts, they can't obtain publicly-
    // trusted TLS certs.
    expect_url_equals_sanitized_url("http://192.168.0.42:8000/"sv, "192.168.0.42:8000"sv);
    expect_url_equals_sanitized_url("http://10.0.0.5:3000/"sv, "10.0.0.5:3000"sv);
    expect_url_equals_sanitized_url("http://172.16.0.1/"sv, "172.16.0.1"sv);
    expect_url_equals_sanitized_url("http://172.31.255.254/"sv, "172.31.255.254"sv);
    expect_url_equals_sanitized_url("http://169.254.1.1/"sv, "169.254.1.1"sv);
    expect_url_equals_sanitized_url("http://[fe80::1]/"sv, "[fe80::1]"sv);
    expect_url_equals_sanitized_url("http://[fd00::1]:8080/"sv, "[fd00::1]:8080"sv);

    // Names without a known public suffix only resolve on a local network or the machine itself, so they get http.
    expect_url_equals_sanitized_url("http://devbox:8080/"sv, "devbox:8080"sv);
    expect_url_equals_sanitized_url("http://nas.local:8080/"sv, "nas.local:8080"sv);
    expect_url_equals_sanitized_url("http://box.internal:3000/"sv, "box.internal:3000"sv);
    expect_url_equals_sanitized_url("http://router.lan:8080/path"sv, "router.lan:8080/path"sv);
    expect_url_equals_sanitized_url("http://box.localdomain:8000/"sv, "box.localdomain:8000"sv);
    // Without a port, such a name is still a search.
    expect_search_url_equals_sanitized_url("nas.local"sv);
    // A name under a known public suffix keeps the https guess, with a port too: home.arpa is on the list.
    expect_url_equals_sanitized_url("https://example.org:8080/"sv, "example.org:8080"sv);
    expect_url_equals_sanitized_url("https://printer.home.arpa:631/"sv, "printer.home.arpa:631"sv);

    // Addresses just outside those ranges keep the https guess.
    expect_url_equals_sanitized_url("https://172.32.0.1/"sv, "172.32.0.1"sv);
    expect_url_equals_sanitized_url("https://11.0.0.1/"sv, "11.0.0.1"sv);
    expect_url_equals_sanitized_url("https://100.64.0.1/"sv, "100.64.0.1"sv); // Shared space (CGNAT) is not local.
    expect_url_equals_sanitized_url("https://8.8.8.8/"sv, "8.8.8.8"sv);
    expect_url_equals_sanitized_url("https://[2001:db8::1]/"sv, "[2001:db8::1]"sv);

    // An explicitly typed scheme is never rewritten.
    expect_url_equals_sanitized_url("https://localhost:8000/"sv, "https://localhost:8000"sv);
    expect_url_equals_sanitized_url("https://127.0.0.1/"sv, "https://127.0.0.1"sv);

    // Reparsing with the http guess keeps a port that's default for https only, and drops a port that's default for http.
    expect_url_equals_sanitized_url("http://localhost:443/"sv, "localhost:443"sv);
    expect_url_equals_sanitized_url("http://localhost/"sv, "localhost:80"sv);

    // Without brackets, ":8000" parses as part of the IPv6 address, not as a port.
    expect_url_equals_sanitized_url("https://[::1:8000]/"sv, "::1:8000"sv);

    // Single-label hostnames other than "localhost" still search – like in other browsers — even if the system resolver
    // might know them (e.g., from the hosts file).
    expect_search_url_equals_sanitized_url("localhost4"sv);
    expect_search_url_equals_sanitized_url("localhost6"sv);

    expect_url_equals_sanitized_url("https://example.com/"sv, "example"sv, WebView::AppendTLD::Yes); // User holds down the Ctrl key.
    expect_url_equals_sanitized_url("https://example.def.com/"sv, "example.def"sv, WebView::AppendTLD::Yes);
    expect_url_equals_sanitized_url("https://com.com/"sv, "com"sv, WebView::AppendTLD::Yes);
    expect_url_equals_sanitized_url("https://localhost.com/"sv, "localhost"sv, WebView::AppendTLD::Yes); // localhost.com is a public site.
    expect_url_equals_sanitized_url("http://127.0.0.1/"sv, "127.0.0.1"sv, WebView::AppendTLD::Yes);      // No TLD is appended to an IP address.
    expect_url_equals_sanitized_url("https://example.com/index.html"sv, "example/index.html"sv, WebView::AppendTLD::Yes);

    expect_search_url_equals_sanitized_url("whatever:example.com"sv);
    expect_search_url_equals_sanitized_url("site:example.com"sv);
    expect_url_equals_sanitized_url("https://host:8080/"sv, "host:8080"sv); // .host is a top-level domain, so this keeps the https guess.
    expect_search_url_equals_sanitized_url("steam://launch/1536610"sv);
    expect_search_url_equals_sanitized_url("mailto:hello@example.com"sv);
    expect_search_url_equals_sanitized_url("geo:23.4,12.4"sv);
    expect_search_url_equals_sanitized_url("javascript:alert(1)"sv);
}

TEST_CASE(single_label_host_with_path)
{
    expect_url_equals_sanitized_url("http://qa--server/"sv, "qa--server/"sv);
    expect_search_url_equals_sanitized_url("-host/"sv);
    expect_search_url_equals_sanitized_url("host-/"sv);
    expect_url_equals_sanitized_url("http://zabbix/"sv, "zabbix/"sv);
    expect_url_equals_sanitized_url("http://zabbix/?x=1"sv, "zabbix/?x=1"sv);
    expect_url_equals_sanitized_url("http://zabbix/#graphs"sv, "zabbix/#graphs"sv);
    expect_url_equals_sanitized_url("http://zabbix/graphs?x=1"sv, "zabbix/graphs?x=1"sv);
    expect_url_equals_sanitized_url("http://what/"sv, "what/"sv);
    expect_url_equals_sanitized_url("http://foo/bar/"sv, "foo/bar/"sv);
    expect_url_equals_sanitized_url("http://foo/bar#x"sv, "foo/bar#x"sv);
    expect_url_equals_sanitized_url("http://foo/bar?q=c++"sv, "foo/bar?q=c++"sv);

    for (auto input : { "zabbix"sv, "hello world"sv, "a/b c/"sv, "c/c++"sv, "foo/bar"sv, "a/b"sv, "foo/bar/baz"sv,
             "zabbix?x=1"sv, "zabbix#graphs"sv, "why?"sv, "what#"sv,
             "a?b/c"sv, "a#b/c"sv, "user@host/path/"sv, "127/path/"sv, "nas.local/path/"sv })
        expect_search_url_equals_sanitized_url(input);
}

TEST_CASE(single_word_search_host)
{
    EXPECT_EQ(WebView::single_word_search_url("qa--server"sv)->serialize(), "http://qa--server/"sv);
    EXPECT_EQ(WebView::single_word_search_url("Zabbix"sv)->serialize(), "http://zabbix/"sv);
    EXPECT_EQ(WebView::single_word_search_url("dev-box2"sv)->serialize(), "http://dev-box2/"sv);
    for (auto input : { ""sv, " "sv, "two words"sv, "a\tb"sv, "host.name"sv, "zabbix."sv, "zabbix/"sv, "user@host"sv,
             "a?b"sv, "a#b"sv, "box:80"sv, "-host"sv, "host-"sv, "-büro"sv, "büro-"sv, "a_b"sv, "c++"sv, "%61"sv, "127"sv, "0x7f"sv,
             "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"sv })
        EXPECT(!WebView::single_word_search_url(input).has_value());
}

TEST_CASE(abbreviated_ipv4_user_input)
{
    for (auto input : { "127\\notes"sv, "127\\notes:8000"sv, "0x7f"sv, "0X7F"sv, "0x7f.1"sv, "127.0x1/path"sv, "0177"sv, "%31%32%37"sv, "127.0.0.1."sv }) {
        expect_search_url_equals_sanitized_url(input);
        expect_user_input_classification(input, WebView::UserInputClassification::Search);
        expect_location_does_not_look_like_url(input);
        expect_context_menu_text_not_url(input);
    }

    // A complete address, an explicit scheme or a port still requests navigation.
    expect_url_equals_sanitized_url("http://127.0.0.1/notes"sv, "127.0.0.1\\notes"sv);
    expect_url_equals_sanitized_url("http://127.0.0.1/"sv, "0x7f.0.0.1"sv);
    expect_url_equals_sanitized_url("https://0.0.0.127/"sv, "https://0x7f"sv);
    expect_url_equals_sanitized_url("http://0.0.0.127:8000/"sv, "0x7f:8000"sv);
    expect_url_equals_sanitized_url("http://0.0.0.127:8000/notes"sv, "0x7f:8000\\notes"sv);
    expect_context_menu_text_url("0x7f.0.0.1"sv, "http://127.0.0.1/"sv);
    expect_url_equals_sanitized_url("http://0x7f.example/"sv, "0x7f.example"sv);
}

TEST_CASE(text_naming_a_network_share_is_not_a_file)
{
    for (auto text : { R"(\\server\share)"sv, R"(\\server\share\file.html)"sv }) {
        EXPECT(!URL::create_with_file_scheme(text).has_value());
        EXPECT(!URL::create_with_url_or_path(text).has_value());
        auto url = WebView::classify_user_input(text).url;
        EXPECT(!url.has_value() || url->scheme() != "file"sv);
    }
#if defined(AK_OS_WINDOWS)
    EXPECT(!URL::create_with_url_or_path("//server/share/file.html"sv).has_value());
#endif
}

TEST_CASE(classify_user_input)
{
    using enum WebView::UserInputClassification;

    expect_user_input_classification("example.org"sv, InternalURL, "https://example.org/"sv);
    expect_user_input_classification("localhost:8080"sv, InternalURL, "http://localhost:8080/"sv);
    expect_user_input_classification("example.com:8080"sv, InternalURL, "https://example.com:8080/"sv);
    expect_user_input_classification("host:8080/path?query#fragment"sv, InternalURL, "https://host:8080/path?query#fragment"sv);
    expect_user_input_classification("1.2:45"sv, InternalURL, "https://1.0.0.2:45/"sv);
    expect_user_input_classification("host:0"sv, InternalURL, "https://host:0/"sv);
    expect_user_input_classification("host:65535"sv, InternalURL, "https://host:65535/"sv);

    expect_user_input_classification("tel:123"sv, ExternalURL, "tel:123"sv);
    expect_user_input_classification("sms:123"sv, ExternalURL, "sms:123"sv);
    expect_user_input_classification("mailto:123"sv, ExternalURL, "mailto:123"sv);
    expect_user_input_classification("mailto:hello@example.com"sv, ExternalURL, "mailto:hello@example.com"sv);
    expect_user_input_classification("geo:23.4,12.4"sv, ExternalURL, "geo:23.4,12.4"sv);
    expect_user_input_classification("steam://launch/1536610"sv, ExternalURL, "steam://launch/1536610"sv);
    expect_user_input_classification("site:example.com"sv, ExternalURL, "site:example.com"sv);
    expect_user_input_classification("host:65536"sv, ExternalURL, "host:65536"sv);

    expect_user_input_classification("hello"sv, Search);
    expect_user_input_classification("hello world"sv, Search);
    expect_user_input_classification("javascript:alert(1)"sv, Search);
}

TEST_CASE(host_named_like_a_denied_scheme)
{
    for (auto name : { "applescript"sv, "htp"sv, "htps"sv, "iehistory"sv, "ierss"sv, "ile"sv, "le"sv, "moz-icon"sv, "ms-cxh"sv, "ms-cxh-full"sv, "ms-msdt"sv, "ps"sv, "search"sv, "search-ms"sv, "tps"sv, "ttp"sv, "ttps"sv }) {
        EXPECT(WebView::ExternalURLRequestPolicy::is_denied_scheme(name));
        auto input = WebView::classify_user_input(ByteString::formatted("{}:8080/path", name));
        EXPECT_EQ(input.classification, WebView::UserInputClassification::InternalURL);
        EXPECT_EQ(input.url->serialized_host(), name);
        EXPECT_EQ(input.url->port(), 8080);

        EXPECT_EQ(WebView::classify_user_input(ByteString::formatted("{}:path", name)).classification, WebView::UserInputClassification::Search);
        EXPECT_EQ(WebView::classify_user_input(ByteString::formatted("{}:65536", name)).classification, WebView::UserInputClassification::Search);
    }
}

TEST_CASE(only_command_line_arguments_name_files_in_the_working_directory)
{
    Test::TemporaryDirectory temporary_directory { "TestWebViewURL"sv };
    auto directory = temporary_directory.path().append("home"sv).string();
    MUST(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes));

    auto previous_working_directory = MUST(Core::System::getcwd());
    ScopeGuard restore_working_directory = [&] { MUST(Core::System::chdir(previous_working_directory)); };
    MUST(Core::System::chdir(temporary_directory.path().string()));

    expect_user_input_classification("home"sv, WebView::UserInputClassification::Search);
    expect_search_url_equals_sanitized_url("home"sv);

    auto typed_path_url = URL::create_with_file_scheme(directory)->serialize();
    expect_user_input_classification(directory, WebView::UserInputClassification::InternalURL, typed_path_url.bytes_as_string_view());

    auto urls = WebView::sanitize_urls(Array { ByteString { "home"sv } });
    EXPECT_EQ(urls.size(), 1u);
    EXPECT_EQ(urls.first(), URL::create_with_file_scheme(MUST(FileSystem::real_path(directory))).value());
}

TEST_CASE(location_looks_like_url)
{
    expect_location_looks_like_url("example.org"sv);
    expect_location_looks_like_url("example.com"sv);
    expect_location_looks_like_url("localhost"sv);
    expect_location_looks_like_url("::1"sv);
    expect_location_looks_like_url("https://example.def"sv);
    expect_location_looks_like_url("site:example.com"sv);
    expect_location_looks_like_url("mailto:hello@example.com"sv);
    expect_location_looks_like_url("steam://launch/1536610"sv);
    expect_location_looks_like_url("geo:23.4,12.4"sv);

    expect_location_does_not_look_like_url("hello"sv);
    expect_location_does_not_look_like_url("hello world"sv);
    expect_location_does_not_look_like_url("example.org hello"sv);
    expect_location_does_not_look_like_url("example.def"sv);
    expect_location_does_not_look_like_url("javascript://alert"sv);
    expect_location_does_not_look_like_url("f"sv);
    expect_location_does_not_look_like_url("cafe"sv);

    expect_location_looks_like_url("example"sv, WebView::AppendTLD::Yes);
}

TEST_CASE(address_text_without_scheme)
{
    EXPECT_EQ(WebView::address_text_without_scheme("https://example.org/path"sv), "example.org/path"sv);
    EXPECT_EQ(WebView::address_text_without_scheme("view-source+x.1://example.org"sv), "example.org"sv);
    EXPECT_EQ(WebView::address_text_without_scheme("example.org/path"sv), "example.org/path"sv);
    EXPECT_EQ(WebView::address_text_without_scheme("example.org/redirect?to=https://x.com/"sv), "example.org/redirect?to=https://x.com/"sv);
    EXPECT_EQ(WebView::address_text_without_scheme("localhost:8080/?to=https://x.com/"sv), "localhost:8080/?to=https://x.com/"sv);
    EXPECT_EQ(WebView::address_text_without_scheme("://example.org"sv), "://example.org"sv);
    EXPECT_EQ(WebView::address_text_without_scheme("1http://example.org"sv), "1http://example.org"sv);
}

TEST_CASE(context_menu_url_text)
{
    expect_context_menu_text_url("ladybird.org"sv, "https://ladybird.org/"sv);
    expect_context_menu_text_url("www.ladybird.org/path?x=1"sv, "https://www.ladybird.org/path?x=1"sv);
    expect_context_menu_text_url("localhost:8000"sv, "http://localhost:8000/"sv);
    expect_context_menu_text_url("https://ladybird.org"sv, "https://ladybird.org/"sv);
    expect_context_menu_text_url("192.168.0.1"sv, "http://192.168.0.1/"sv);

    expect_context_menu_text_not_url("ladybird"sv);
    expect_context_menu_text_not_url("ladybird org"sv);
    expect_context_menu_text_not_url("ladybird.org hello"sv);
    expect_context_menu_text_not_url("192"sv);
    expect_context_menu_text_not_url("192.168"sv);
    expect_context_menu_text_not_url("192.168.0"sv);
    expect_context_menu_text_not_url("192.168.0.999"sv);
    expect_context_menu_text_not_url("12:30"sv);
    expect_context_menu_text_not_url("./Meta/ladybird.py"sv);
    expect_context_menu_text_not_url("../ladybird.org"sv);
    expect_context_menu_text_not_url("/tmp/ladybird.org"sv);
    expect_context_menu_text_not_url("\\example.com"sv);
    expect_context_menu_text_not_url("\\127.0.0.1"sv);
    expect_context_menu_text_not_url(":8080/foo"sv);
    expect_context_menu_text_not_url("?x"sv);
    expect_context_menu_text_not_url("#top"sv);
}

TEST_CASE(autocomplete_url_matching)
{
    expect_autocomplete_urls_match("example.com/path?q=1#fragment"sv, "https://example.com/path?q=1#fragment"sv);
    expect_autocomplete_urls_match("https://example.com/page#:~:text=target"sv, "https://example.com/page#:~:text=target"sv);

    expect_autocomplete_urls_do_not_match("google.com"sv, "https://www.google.com/"sv);
    expect_autocomplete_urls_do_not_match("http://example.com"sv, "https://example.com/"sv);
    expect_autocomplete_urls_do_not_match("https://example.com/path"sv, "https://example.com/other"sv);
    expect_autocomplete_urls_do_not_match("https://example.com"sv, "https://example.com:8443"sv);
    expect_autocomplete_urls_do_not_match("hello"sv, "https://hello.example/"sv);
    expect_autocomplete_urls_do_not_match("steam://launch/1536610"sv, "https://steam://launch/1536610"sv);
    expect_autocomplete_urls_do_not_match("example.com/path?q=1"sv, "https://example.com/path?q=1#fragment"sv);
    expect_autocomplete_urls_do_not_match("https://example.com/page"sv, "https://example.com/page#:~:text=target"sv);
    expect_autocomplete_urls_do_not_match("https://example.com/page#section"sv, "https://example.com/page#section:~:text=target"sv);
}

TEST_CASE(autocomplete_url_completion)
{
    expect_autocomplete_url_can_complete("red"sv, "https://reddit.com/"sv);
    expect_autocomplete_url_can_complete("reddit.co"sv, "https://reddit.com/"sv);
    expect_autocomplete_url_can_complete("https://reddit.co"sv, "https://www.reddit.com/"sv);
    expect_autocomplete_url_can_complete("www.reddit.co"sv, "https://www.reddit.com/"sv);
    expect_autocomplete_url_can_complete("example.com/page#sec"sv, "https://example.com/page#section"sv);
    expect_autocomplete_url_can_complete("bücher.de/str"sv, "https://www.xn--bcher-kva.de/stra%C3%9Fe"sv);
    expect_autocomplete_url_can_complete("xn--bcher-kva.de/stra%C3"sv, "https://www.xn--bcher-kva.de/stra%C3%9Fe"sv);

    expect_autocomplete_url_cannot_complete("reddit.com"sv, "https://reddit.com/"sv);
    expect_autocomplete_url_cannot_complete("reddit.co"sv, "https://reddit.co/"sv);
    expect_autocomplete_url_cannot_complete("reddit.co"sv, "https://reddit.net/"sv);
    expect_autocomplete_url_cannot_complete("reddit.com/r"sv, "https://reddit.com/"sv);
    expect_autocomplete_url_cannot_complete("http://reddit.co"sv, "https://reddit.com/"sv);
}

TEST_CASE(autocomplete_suggestion_display_text)
{
    WebView::AutocompleteSuggestion url_suggestion;
    url_suggestion.source = WebView::AutocompleteSuggestionSource::History;
    url_suggestion.text = "https://www.example.com/"_string;
    EXPECT_EQ(WebView::autocomplete_suggestion_display_text(url_suggestion), "example.com"sv);

    url_suggestion.source = WebView::AutocompleteSuggestionSource::LiteralURL;
    url_suggestion.text = "steam://launch/1536610"_string;
    EXPECT_EQ(WebView::autocomplete_suggestion_display_text(url_suggestion), "steam://launch/1536610"sv);

    WebView::AutocompleteSuggestion search_suggestion;
    search_suggestion.source = WebView::AutocompleteSuggestionSource::Search;
    search_suggestion.text = "https://example.com/"_string;
    EXPECT_EQ(WebView::autocomplete_suggestion_display_text(search_suggestion), "https://example.com/"sv);
}

TEST_CASE(search_query_percent_encoding)
{
    expect_url_equals_sanitized_url("https://ecosia.org/search?q=a%26b"sv, "a&b"sv);
    expect_url_equals_sanitized_url("https://ecosia.org/search?q=c%2B%2B"sv, "c++"sv);
    expect_url_equals_sanitized_url("https://ecosia.org/search?q=100%25%20of%20%2441"sv, "100% of $41"sv);
    expect_url_equals_sanitized_url("https://ecosia.org/search?q=a%2Cb%20%2341"sv, "a,b #41"sv);

    WebView::SearchEngine engine_with_suggestions {
        .name = "Test"_string,
        .query_url = "https://ecosia.org/search?q=%s"_string,
        .suggestions_url = "https://ac.ecosia.org/autocomplete?q=%s&type=list"_string,
    };
    auto suggestions_url = engine_with_suggestions.suggestions_url_for_query("a&b"sv);
    EXPECT(suggestions_url.has_value());
    EXPECT_EQ(suggestions_url->to_string(), "https://ac.ecosia.org/autocomplete?q=a%26b&type=list"sv);
}

TEST_CASE(search_query_display_truncation)
{
    EXPECT_EQ(s_test_engine.format_search_query_for_display("short"sv), "Search Test for “short”"sv);

    // The 32nd byte falls in the middle of the first "é".
    EXPECT_EQ(s_test_engine.format_search_query_for_display("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaéé"sv), "Search Test for “aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaé…”"sv);
}

TEST_CASE(host_for_display)
{
    auto expect_host_for_display = [](StringView host, StringView expected) {
        auto url = URL::Parser::basic_parse(MUST(String::formatted("https://{}/", host)));
        VERIFY(url.has_value());
        EXPECT_EQ(WebView::host_for_display(*url->host()), expected);
    };
    auto expect_unicode = [&](StringView domain) {
        expect_host_for_display(domain, domain);
    };
    auto expect_punycode = [&](StringView domain) {
        auto url = URL::Parser::basic_parse(MUST(String::formatted("https://{}/", domain)));
        VERIFY(url.has_value());
        EXPECT_NE(url->serialized_host(), domain);
        expect_host_for_display(domain, url->serialized_host());
    };

    expect_host_for_display("www.example.com"sv, "www.example.com"sv);
    expect_host_for_display("127.0.0.1"sv, "127.0.0.1"sv);
    expect_host_for_display("[::1]"sv, "[::1]"sv);
    expect_host_for_display("xn--80ak6aa92e.xn--bcher-kva.de."sv, "xn--80ak6aa92e.bücher.de."sv);

    expect_unicode("bücher.de"sv);
    expect_unicode("пример.рф"sv);
    expect_unicode("例え.jp"sv);
    expect_unicode("مثال.مصر"sv);
    expect_unicode("ตัวอย่าง.com"sv);

    // Latin is only mixed with Chinese, Japanese and Korean.
    expect_unicode("hello中国.com"sv);
    expect_unicode("eコマース.jp"sv);
    expect_punycode("аpple.com"sv);
    expect_punycode("gοogle.com"sv);
    expect_punycode("helloமி.com"sv);

    // A label written only in letters that look like Latin letters, where its script is not expected.
    expect_punycode("аррӏе.com"sv);
    expect_punycode("акамаі.com"sv);
    expect_punycode("теѕт.com"sv);
    expect_unicode("аррӏе.ru"sv);
    expect_unicode("аррӏе.рф"sv);
    expect_unicode("аррӏебанк.com"sv);
    expect_host_for_display("xn--80ak6aa92e"sv, "xn--80ak6aa92e"sv);
    expect_host_for_display("xn--80ak6aa92e."sv, "xn--80ak6aa92e."sv);
    expect_punycode("บพเแ.com"sv);
    expect_unicode("บพเแ.th"sv);
    expect_punycode("ρορ.com"sv);
    expect_unicode("ρορ.gr"sv);
    expect_unicode("ρορ.ελ"sv);
    expect_unicode("δοκιμή.com"sv);
    expect_punycode("հսլս.com"sv);
    expect_unicode("հսլս.am"sv);
    expect_unicode("օրինակ.com"sv);
    expect_punycode("וח.com"sv);
    expect_unicode("וח.il"sv);
    expect_punycode("იოყ.com"sv);
    expect_unicode("იოყ.ge"sv);
    expect_punycode("ሀሠ.com"sv);
    expect_unicode("ሀሠ.et"sv);
    expect_punycode("ဂဝ.com"sv);
    expect_unicode("ဂဝ.mm"sv);
    expect_punycode("०००.com"sv);
    expect_punycode("০৭.com"sv);
    expect_punycode("ಽ೦.com"sv);
    expect_punycode("ടഠ.com"sv);
    expect_unicode("उदाहरण.com"sv);

    // A label written only in digits and characters that look like digits.
    expect_punycode("зз.com"sv);
    expect_punycode("1з5.com"sv);
    expect_punycode("೩೭.com"sv);
    expect_unicode("з5а.com"sv);

    // Digits of more than one numbering system.
    expect_punycode("१2.com"sv);

    // Characters that are not allowed in identifiers, or that look like punctuation.
    expect_punycode("aĸb.com"sv);
    expect_punycode("a‐b.com"sv);
    expect_punycode("aʼb.com"sv);
    expect_punycode("ա֊բ.com"sv);

    // Letters that look like other letters outside the languages that use them.
    expect_punycode("þing.com"sv);
    expect_unicode("þing.is"sv);
    expect_punycode("əli.com"sv);
    expect_unicode("əli.az"sv);
    expect_punycode("l·l.com"sv);
    expect_unicode("l·l.cat"sv);
    expect_punycode("a·l.cat"sv);

    // Characters that look like a slash or like Latin letters, away from Chinese and Japanese text.
    expect_punycode("aノb.jp"sv);
    expect_punycode("aノ.jp"sv);
    expect_punycode("1ノ.jp"sv);
    expect_punycode("2024ノ12.jp"sv);
    expect_unicode("カノジョ.jp"sv);
    expect_unicode("ノ.jp"sv);
    expect_punycode("a工b.com"sv);
    expect_punycode("paypal1工.com"sv);
    expect_punycode("google二example.com"sv);
    expect_punycode("a丶中.com"sv);
    expect_unicode("一二三.jp"sv);
    expect_unicode("工業.com"sv);
    expect_unicode("1工.com"sv);
    expect_unicode("東京-一番.jp"sv);
    expect_unicode("カ-ン.jp"sv);

    // Kana marks and letters that look like other text away from the Kana they belong with.
    expect_punycode("aーb.jp"sv);
    expect_unicode("コーヒー.jp"sv);
    expect_punycode("aヽ.jp"sv);
    expect_unicode("カヽ.jp"sv);
    expect_punycode("カへカ.jp"sv);
    expect_unicode("カへカ漢.jp"sv);
    expect_unicode("カフェへ行く.jp"sv);
    expect_punycode("a・b.jp"sv);
    expect_punycode("bü・ü.jp"sv);
    expect_unicode("カ・カ.jp"sv);

    // Combining marks that hide a dot, or that follow a letter that is not Latin, Greek or Cyrillic.
    expect_punycode("i\u0307.com"sv);
    expect_punycode("\u0131\u0301.com"sv);
    expect_punycode("カ\u0301.jp"sv);
    expect_punycode("a1\u0301.com"sv);
    expect_punycode("\u0131\u0323.com"sv);
    expect_unicode("q\u0301.com"sv);
}

TEST_CASE(serialized_forms_of_address_text)
{
    auto expect_forms = [](StringView text, Vector<StringView> expected_forms) {
        auto forms = WebView::serialized_forms_of_address_text(text);
        EXPECT_EQ(forms.size(), expected_forms.size());
        for (size_t i = 0; i < min(forms.size(), expected_forms.size()); ++i)
            EXPECT_EQ(forms[i], expected_forms[i]);
    };

    expect_forms("example.com/path"sv, {});
    expect_forms("bücher"sv, { "xn--bcher-kva"sv, "b%C3%BCcher"sv });
    expect_forms("Bücher.de/str"sv, { "xn--bcher-kva.de/str"sv, "B%C3%BCcher.de/str"sv });
    expect_forms("example.com/straße?q=汉"sv, { "example.com/stra%C3%9Fe?q=%E6%B1%89"sv });
    expect_forms("https://user@www.例え.jp:8080/パス"sv, { "https://user@www.xn--r8jz45g.jp:8080/%E3%83%91%E3%82%B9"sv, "https://user@www.%E4%BE%8B%E3%81%88.jp:8080/%E3%83%91%E3%82%B9"sv });
    expect_forms("straße berlin"sv, { "stra%C3%9Fe berlin"sv });
    expect_forms("example.com\uFF0Ffoo"sv, { "example.com%EF%BC%8Ffoo"sv });
    expect_forms("example.com\uFF1A80"sv, { "example.com%EF%BC%9A80"sv });
    expect_forms("user\uFF20example.com"sv, { "user%EF%BC%A0example.com"sv });
}
