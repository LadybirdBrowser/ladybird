/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2025-2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <LibTest/TestCase.h>

#include <LibURL/InternalURLs.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>

TEST_CASE(basic)
{
    {
        auto url = URL::Parser::basic_parse("http://www.serenityos.org"sv);
        EXPECT_EQ(url.has_value(), true);
        EXPECT_EQ(url->scheme(), "http");
        EXPECT_EQ(url->serialized_host(), "www.serenityos.org");
        EXPECT_EQ(url->port_or_default(), 80);
        EXPECT_EQ(url->serialize_path(), "/");
        EXPECT(!url->query().has_value());
        EXPECT(!url->fragment().has_value());
    }
    {
        auto url = URL::Parser::basic_parse("https://www.serenityos.org/index.html"sv);
        EXPECT_EQ(url.has_value(), true);
        EXPECT_EQ(url->scheme(), "https");
        EXPECT_EQ(url->serialized_host(), "www.serenityos.org");
        EXPECT_EQ(url->port_or_default(), 443);
        EXPECT_EQ(url->serialize_path(), "/index.html");
        EXPECT(!url->query().has_value());
        EXPECT(!url->fragment().has_value());
    }
    {
        auto url = URL::Parser::basic_parse("https://www.serenityos.org1/index.html"sv);
        EXPECT_EQ(url.has_value(), true);
        EXPECT_EQ(url->scheme(), "https");
        EXPECT_EQ(url->serialized_host(), "www.serenityos.org1");
        EXPECT_EQ(url->port_or_default(), 443);
        EXPECT_EQ(url->serialize_path(), "/index.html");
        EXPECT(!url->query().has_value());
        EXPECT(!url->fragment().has_value());
    }
    {
        auto url = URL::Parser::basic_parse("https://localhost:1234/~anon/test/page.html"sv);
        EXPECT_EQ(url.has_value(), true);
        EXPECT_EQ(url->scheme(), "https");
        EXPECT_EQ(url->serialized_host(), "localhost");
        EXPECT_EQ(url->port_or_default(), 1234);
        EXPECT_EQ(url->serialize_path(), "/~anon/test/page.html");
        EXPECT(!url->query().has_value());
        EXPECT(!url->fragment().has_value());
    }
    {
        auto url = URL::Parser::basic_parse("http://www.serenityos.org/index.html?#"sv);
        EXPECT_EQ(url.has_value(), true);
        EXPECT_EQ(url->scheme(), "http");
        EXPECT_EQ(url->serialized_host(), "www.serenityos.org");
        EXPECT_EQ(url->port_or_default(), 80);
        EXPECT_EQ(url->serialize_path(), "/index.html");
        EXPECT_EQ(url->query(), "");
        EXPECT_EQ(url->fragment(), "");
    }
    {
        auto url = URL::Parser::basic_parse("http://www.serenityos.org/index.html?foo=1&bar=2"sv);
        EXPECT_EQ(url.has_value(), true);
        EXPECT_EQ(url->scheme(), "http");
        EXPECT_EQ(url->serialized_host(), "www.serenityos.org");
        EXPECT_EQ(url->port_or_default(), 80);
        EXPECT_EQ(url->serialize_path(), "/index.html");
        EXPECT_EQ(url->query(), "foo=1&bar=2");
        EXPECT(!url->fragment().has_value());
    }
    {
        auto url = URL::Parser::basic_parse("http://www.serenityos.org/index.html#fragment"sv);
        EXPECT_EQ(url.has_value(), true);
        EXPECT_EQ(url->scheme(), "http");
        EXPECT_EQ(url->serialized_host(), "www.serenityos.org");
        EXPECT_EQ(url->port_or_default(), 80);
        EXPECT_EQ(url->serialize_path(), "/index.html");
        EXPECT(!url->query().has_value());
        EXPECT_EQ(url->fragment(), "fragment");
    }
    {
        auto url = URL::Parser::basic_parse("http://www.serenityos.org/index.html?foo=1&bar=2&baz=/?#frag/ment?test#"sv);
        EXPECT_EQ(url.has_value(), true);
        EXPECT_EQ(url->scheme(), "http");
        EXPECT_EQ(url->serialized_host(), "www.serenityos.org");
        EXPECT_EQ(url->port_or_default(), 80);
        EXPECT_EQ(url->serialize_path(), "/index.html");
        EXPECT_EQ(url->query(), "foo=1&bar=2&baz=/?");
        EXPECT_EQ(url->fragment(), "frag/ment?test#");
    }
}

TEST_CASE(set_port_of_every_magnitude)
{
    auto url = URL::Parser::basic_parse("http://example.com/"sv);
    VERIFY(url.has_value());
    for (auto port : { 8080, 32767, 32768, 40000, 65535 }) {
        url->set_port(port);
        EXPECT_EQ(url->port_or_default(), port);
        EXPECT_EQ(url->serialize(), MUST(String::formatted("http://example.com:{}/", port)));
    }
    url->set_port({});
    EXPECT_EQ(url->serialize(), "http://example.com/"sv);
}

TEST_CASE(some_bad_urls)
{
    EXPECT_EQ(URL::Parser::basic_parse("http//serenityos.org"sv).has_value(), false);
    EXPECT_EQ(URL::Parser::basic_parse("serenityos.org"sv).has_value(), false);
    EXPECT_EQ(URL::Parser::basic_parse("://serenityos.org"sv).has_value(), false);
    EXPECT_EQ(URL::Parser::basic_parse("://:80"sv).has_value(), false);
    EXPECT_EQ(URL::Parser::basic_parse("http://serenityos.org:80:80/"sv).has_value(), false);
    EXPECT_EQ(URL::Parser::basic_parse("http://serenityos.org:80:80"sv).has_value(), false);
    EXPECT_EQ(URL::Parser::basic_parse("http://serenityos.org:abc"sv).has_value(), false);
    EXPECT_EQ(URL::Parser::basic_parse("http://serenityos.org:abc:80"sv).has_value(), false);
    EXPECT_EQ(URL::Parser::basic_parse("http://serenityos.org:abc:80/"sv).has_value(), false);
}

TEST_CASE(serialization)
{
    EXPECT_EQ(URL::Parser::basic_parse("http://www.serenityos.org/"sv)->serialize(), "http://www.serenityos.org/");
    EXPECT_EQ(URL::Parser::basic_parse("http://www.serenityos.org:0/"sv)->serialize(), "http://www.serenityos.org:0/");
    EXPECT_EQ(URL::Parser::basic_parse("http://www.serenityos.org:80/"sv)->serialize(), "http://www.serenityos.org/");
    EXPECT_EQ(URL::Parser::basic_parse("http://www.serenityos.org:81/"sv)->serialize(), "http://www.serenityos.org:81/");
    EXPECT_EQ(URL::Parser::basic_parse("https://www.serenityos.org:443/foo/bar.html?query#fragment"sv)->serialize(), "https://www.serenityos.org/foo/bar.html?query#fragment");
}

TEST_CASE(file_url_with_hostname)
{
    auto url = URL::Parser::basic_parse("file://courage/my/file"sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->scheme(), "file");
    EXPECT_EQ(url->serialized_host(), "courage");
    EXPECT_EQ(url->port_or_default(), 0);
    EXPECT_EQ(url->serialize_path(), "/my/file");
    EXPECT_EQ(url->serialize(), "file://courage/my/file");
    EXPECT(!url->query().has_value());
    EXPECT(!url->fragment().has_value());
}

TEST_CASE(file_url_with_localhost)
{
    auto url = URL::Parser::basic_parse("file://localhost/my/file"sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->scheme(), "file");
    EXPECT_EQ(url->serialized_host(), "");
    EXPECT_EQ(url->serialize_path(), "/my/file");
    EXPECT_EQ(url->serialize(), "file:///my/file");
}

TEST_CASE(file_url_without_hostname)
{
    auto url = URL::Parser::basic_parse("file:///my/file"sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->scheme(), "file");
    EXPECT_EQ(url->serialized_host(), "");
    EXPECT_EQ(url->serialize_path(), "/my/file");
    EXPECT_EQ(url->serialize(), "file:///my/file");
}

TEST_CASE(file_url_with_encoded_characters)
{
    auto url = URL::Parser::basic_parse("file:///my/file/test%23file.txt"sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->scheme(), "file");
    EXPECT_EQ(url->serialize_path(), "/my/file/test%23file.txt");
    EXPECT_EQ(URL::percent_decode(url->serialize_path()), "/my/file/test#file.txt");
    EXPECT(!url->query().has_value());
    EXPECT(!url->fragment().has_value());
}

TEST_CASE(file_url_with_fragment)
{
    auto url = URL::Parser::basic_parse("file:///my/file#fragment"sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->scheme(), "file");
    EXPECT_EQ(url->serialize_path(), "/my/file");
    EXPECT(!url->query().has_value());
    EXPECT_EQ(url->fragment(), "fragment");
}

TEST_CASE(file_url_with_root_path)
{
    auto url = URL::Parser::basic_parse("file:///"sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->scheme(), "file");
    EXPECT_EQ(url->serialize_path(), "/");
}

TEST_CASE(file_url_serialization)
{
    EXPECT_EQ(URL::Parser::basic_parse("file://courage/my/file"sv)->serialize(), "file://courage/my/file");
    EXPECT_EQ(URL::Parser::basic_parse("file://localhost/my/file"sv)->serialize(), "file:///my/file");
    EXPECT_EQ(URL::Parser::basic_parse("file:///my/file"sv)->serialize(), "file:///my/file");
    EXPECT_EQ(URL::Parser::basic_parse("file:///my/directory/"sv)->serialize(), "file:///my/directory/");
    EXPECT_EQ(URL::Parser::basic_parse("file:///my/file%23test"sv)->serialize(), "file:///my/file%23test");
    EXPECT_EQ(URL::Parser::basic_parse("file:///my/file#fragment"sv)->serialize(), "file:///my/file#fragment");
}

TEST_CASE(file_url_relative)
{
    EXPECT_EQ(URL::Parser::basic_parse("https://vkoskiv.com/index.html"sv)->complete_url("/static/foo.js"sv)->serialize(), "https://vkoskiv.com/static/foo.js");
    EXPECT_EQ(URL::Parser::basic_parse("file:///home/vkoskiv/test/index.html"sv)->complete_url("/static/foo.js"sv)->serialize(), "file:///static/foo.js");
    EXPECT_EQ(URL::Parser::basic_parse("https://vkoskiv.com/index.html"sv)->complete_url("static/foo.js"sv)->serialize(), "https://vkoskiv.com/static/foo.js");
    EXPECT_EQ(URL::Parser::basic_parse("file:///home/vkoskiv/test/index.html"sv)->complete_url("static/foo.js"sv)->serialize(), "file:///home/vkoskiv/test/static/foo.js");
}

TEST_CASE(about_url)
{
    auto url = URL::Parser::basic_parse("about:blank"sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->scheme(), "about");
    EXPECT(!url->host().has_value());
    EXPECT_EQ(url->serialize_path(), "blank");
    EXPECT(!url->query().has_value());
    EXPECT(!url->fragment().has_value());
    EXPECT_EQ(url->serialize(), "about:blank");
}

TEST_CASE(webui_url)
{
    auto is_webui_url = [](StringView url) {
        return URL::is_webui_url(URL::Parser::basic_parse(url).release_value());
    };

    EXPECT(is_webui_url("about:settings"sv));
    EXPECT(is_webui_url("about:settings#"sv));
    EXPECT(is_webui_url("about:settings#privacy"sv));
    EXPECT(is_webui_url("about:settings?query"sv));
    EXPECT(is_webui_url("about:settings?query#privacy"sv));
    EXPECT(is_webui_url("about:devtools"sv));

    EXPECT(!is_webui_url("about:blank"sv));
    EXPECT(!is_webui_url("about:blank#settings"sv));
    EXPECT(!is_webui_url("about:srcdoc"sv));
    EXPECT(!is_webui_url("about:error"sv));
    EXPECT(!is_webui_url("about:settings/privacy"sv));
    EXPECT(!is_webui_url("about:/settings"sv));
    EXPECT(!is_webui_url("about://settings"sv));
    EXPECT(!is_webui_url("about://example.com/settings"sv));
    EXPECT(!is_webui_url("data:settings"sv));
    EXPECT(!is_webui_url("https://settings/"sv));
    EXPECT(!is_webui_url("https://example.com/#about:settings"sv));
}

TEST_CASE(mailto_url)
{
    auto url = URL::Parser::basic_parse("mailto:mail@example.com"sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->scheme(), "mailto");
    EXPECT(!url->host().has_value());
    EXPECT_EQ(url->port_or_default(), 0);
    EXPECT_EQ(url->path_segment_count(), 1u);
    EXPECT_EQ(url->path_segment_at_index(0), "mail@example.com");
    EXPECT(!url->query().has_value());
    EXPECT(!url->fragment().has_value());
    EXPECT_EQ(url->serialize(), "mailto:mail@example.com");
}

TEST_CASE(mailto_url_with_subject)
{
    auto url = URL::Parser::basic_parse("mailto:mail@example.com?subject=test"sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->scheme(), "mailto");
    EXPECT(!url->host().has_value());
    EXPECT_EQ(url->port_or_default(), 0);
    EXPECT_EQ(url->path_segment_count(), 1u);
    EXPECT_EQ(url->path_segment_at_index(0), "mail@example.com");
    EXPECT_EQ(url->query(), "subject=test");
    EXPECT(!url->fragment().has_value());
    EXPECT_EQ(url->serialize(), "mailto:mail@example.com?subject=test");
}

TEST_CASE(trailing_slash_with_complete_url)
{
    EXPECT_EQ(URL::Parser::basic_parse("http://a/b/"sv)->complete_url("c/"sv)->serialize(), "http://a/b/c/");
    EXPECT_EQ(URL::Parser::basic_parse("http://a/b/"sv)->complete_url("c"sv)->serialize(), "http://a/b/c");
    EXPECT_EQ(URL::Parser::basic_parse("http://a/b"sv)->complete_url("c/"sv)->serialize(), "http://a/c/");
    EXPECT_EQ(URL::Parser::basic_parse("http://a/b"sv)->complete_url("c"sv)->serialize(), "http://a/c");
}

TEST_CASE(trailing_port)
{
    auto url = URL::Parser::basic_parse("http://example.com:8086"sv);
    EXPECT_EQ(url->port_or_default(), 8086);
}

TEST_CASE(port_overflow)
{
    EXPECT_EQ(URL::Parser::basic_parse("http://example.com:123456789/"sv).has_value(), false);
}

TEST_CASE(equality)
{
    EXPECT(URL::Parser::basic_parse("http://serenityos.org"sv)->equals(URL::Parser::basic_parse("http://serenityos.org#test"sv).value(), URL::ExcludeFragment::Yes));
    EXPECT_EQ(URL::Parser::basic_parse("http://example.com/index.html"sv), URL::Parser::basic_parse("http://ex%61mple.com/index.html"sv));
    EXPECT_EQ(URL::Parser::basic_parse("file:///my/file"sv), URL::Parser::basic_parse("file://localhost/my/file"sv));
    EXPECT_NE(URL::Parser::basic_parse("http://serenityos.org/index.html"sv), URL::Parser::basic_parse("http://serenityos.org/test.html"sv));
}

#ifndef AK_OS_WINDOWS
TEST_CASE(create_with_file_scheme)
{
    auto maybe_url = URL::create_with_file_scheme("/home/anon/README.md");
    EXPECT(maybe_url.has_value());
    auto url = maybe_url.release_value();
    EXPECT_EQ(url.scheme(), "file");
    EXPECT_EQ(url.port_or_default(), 0);
    EXPECT_EQ(url.path_segment_count(), 3u);
    EXPECT_EQ(url.path_segment_at_index(0), "home");
    EXPECT_EQ(url.path_segment_at_index(1), "anon");
    EXPECT_EQ(url.path_segment_at_index(2), "README.md");
    EXPECT_EQ(url.serialize_path(), "/home/anon/README.md");
    EXPECT(!url.query().has_value());
    EXPECT(!url.fragment().has_value());

    maybe_url = URL::create_with_file_scheme("/home/anon/");
    EXPECT(maybe_url.has_value());
    url = maybe_url.release_value();
    EXPECT_EQ(url.path_segment_count(), 3u);
    EXPECT_EQ(url.path_segment_at_index(0), "home");
    EXPECT_EQ(url.path_segment_at_index(1), "anon");
    EXPECT_EQ(url.path_segment_at_index(2), "");
    EXPECT_EQ(url.serialize_path(), "/home/anon/");

    url = URL::Parser::basic_parse("file:///home/anon/"sv).value();
    EXPECT_EQ(url.serialize_path(), "/home/anon/");
}
#else
TEST_CASE(create_with_file_scheme)
{
    // create_with_file_scheme doesn't work for Unix paths on Windows because it returns nothing if the path is not absolute
    auto maybe_url = URL::create_with_file_scheme("C:\\home\\anon\\README.md");
    EXPECT(maybe_url.has_value());
    auto url = maybe_url.release_value();
    EXPECT_EQ(url.scheme(), "file");
    EXPECT_EQ(url.port_or_default(), 0);
    EXPECT_EQ(url.path_segment_count(), 4u);
    EXPECT_EQ(url.path_segment_at_index(0), "C:");
    EXPECT_EQ(url.path_segment_at_index(1), "home");
    EXPECT_EQ(url.path_segment_at_index(2), "anon");
    EXPECT_EQ(url.path_segment_at_index(3), "README.md");
    EXPECT_EQ(url.serialize_path(), "/C:/home/anon/README.md");
    EXPECT_EQ(url.file_path(), "C:/home/anon/README.md");
    EXPECT(!url.query().has_value());
    EXPECT(!url.fragment().has_value());

    maybe_url = URL::create_with_file_scheme("C:/home/anon/");
    EXPECT(maybe_url.has_value());
    url = maybe_url.release_value();
    EXPECT_EQ(url.path_segment_count(), 4u);
    EXPECT_EQ(url.path_segment_at_index(0), "C:");
    EXPECT_EQ(url.path_segment_at_index(1), "home");
    EXPECT_EQ(url.path_segment_at_index(2), "anon");
    EXPECT_EQ(url.path_segment_at_index(3), "");
    EXPECT_EQ(url.serialize_path(), "/C:/home/anon/");

    url = URL::Parser::basic_parse("file://C:/home/anon/"sv).value();
    EXPECT_EQ(url.serialize_path(), "/C:/home/anon/");

    url = URL::Parser::basic_parse("file:///home/anon/"sv).value();
    EXPECT_EQ(url.serialize_path(), "/home/anon/");
}
#endif

TEST_CASE(complete_url)
{
    auto base_url = URL::Parser::basic_parse("http://serenityos.org/index.html#fragment"sv);
    auto url = base_url->complete_url("test.html"sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->scheme(), "http");
    EXPECT_EQ(url->serialized_host(), "serenityos.org");
    EXPECT_EQ(url->serialize_path(), "/test.html");
    EXPECT(!url->query().has_value());
    EXPECT_EQ(url->has_an_opaque_path(), false);

    EXPECT(base_url->complete_url("../index.html#fragment"sv)->equals(*base_url));
}

TEST_CASE(leading_whitespace)
{
    auto url = URL::Parser::basic_parse("   https://foo.com/"sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->to_byte_string(), "https://foo.com/");
}

TEST_CASE(trailing_whitespace)
{
    auto url = URL::Parser::basic_parse("https://foo.com/   "sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->to_byte_string(), "https://foo.com/");
}

TEST_CASE(leading_and_trailing_whitespace)
{
    auto url = URL::Parser::basic_parse("      https://foo.com/   "sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->to_byte_string(), "https://foo.com/");
}

TEST_CASE(unicode)
{
    auto url = URL::Parser::basic_parse("http://example.com/_ünicöde_téxt_©"sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->serialize_path(), "/_%C3%BCnic%C3%B6de_t%C3%A9xt_%C2%A9");
    EXPECT_EQ(URL::percent_decode(url->serialize_path()), "/_ünicöde_téxt_©");
    EXPECT(!url->query().has_value());
    EXPECT(!url->fragment().has_value());
}

TEST_CASE(wtf8_surrogates_are_replaced_before_url_parsing)
{
    {
        auto url = URL::Parser::basic_parse("http://example.com/\xED\xA0\x80-\xED\xB0\x80?\xED\xBF\xBF"sv);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialize_path(), "/%EF%BF%BD-%EF%BF%BD");
        EXPECT_EQ(url->query(), "%EF%BF%BD");
        EXPECT_EQ(url->serialize(), "http://example.com/%EF%BF%BD-%EF%BF%BD?%EF%BF%BD");
    }

    {
        auto host = URL::Parser::parse_host("\xED\xA0\x80host\xED\xBF\xBF"sv, true);
        EXPECT(host.has_value());
        EXPECT_EQ(host->serialize(), "%EF%BF%BDhost%EF%BF%BD");
    }
}

TEST_CASE(query_with_non_ascii)
{
    {
        Optional<URL::URL> url = URL::Parser::basic_parse("http://example.com/?utf8=✓"sv);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialize_path(), "/"sv);
        EXPECT_EQ(url->query(), "utf8=%E2%9C%93");
        EXPECT(!url->fragment().has_value());
    }
    {
        Optional<URL::URL> url = URL::Parser::basic_parse("http://example.com/?shift_jis=✓"sv, {}, "shift_jis"sv);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialize_path(), "/"sv);
        EXPECT_EQ(url->query(), "shift_jis=%26%2310003%3B");
        EXPECT(!url->fragment().has_value());
    }
}

TEST_CASE(fragment_with_non_ascii)
{
    {
        Optional<URL::URL> url = URL::Parser::basic_parse("http://example.com/#✓"sv);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialize_path(), "/"sv);
        EXPECT(!url->query().has_value());
        EXPECT_EQ(url->fragment(), "%E2%9C%93");
    }
    {
        Optional<URL::URL> url = URL::Parser::basic_parse("http://example.com/#✓"sv, {}, "shift_jis"sv);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialize_path(), "/"sv);
        EXPECT(!url->query().has_value());
        EXPECT_EQ(url->fragment(), "%E2%9C%93");
    }
}

TEST_CASE(complete_file_url_with_base)
{
    auto url = URL::Parser::basic_parse("file:///home/index.html"sv);
    EXPECT(url.has_value());
    EXPECT_EQ(url->serialize_path(), "/home/index.html");
    EXPECT_EQ(url->path_segment_count(), 2u);
    EXPECT_EQ(url->path_segment_at_index(0), "home");
    EXPECT_EQ(url->path_segment_at_index(1), "index.html");

    auto sub_url = url->complete_url("js/app.js"sv);
    EXPECT(sub_url.has_value());
    EXPECT_EQ(sub_url->serialize_path(), "/home/js/app.js");
}

TEST_CASE(empty_url_with_base_url)
{
    auto base_url = URL::Parser::basic_parse("https://foo.com/"sv);
    Optional<URL::URL> parsed_url = URL::Parser::basic_parse(""sv, base_url);
    EXPECT_EQ(parsed_url.has_value(), true);
    EXPECT(base_url->equals(*parsed_url));
}

TEST_CASE(google_street_view)
{
    constexpr auto streetview_url = "https://www.google.co.uk/maps/@53.3354159,-1.9573545,3a,75y,121.1h,75.67t/data=!3m7!1e1!3m5!1sSY8xCv17jAX4S7SRdV38hg!2e0!6shttps:%2F%2Fstreetviewpixels-pa.googleapis.com%2Fv1%2Fthumbnail%3Fpanoid%3DSY8xCv17jAX4S7SRdV38hg%26cb_client%3Dmaps_sv.tactile.gps%26w%3D203%26h%3D100%26yaw%3D188.13148%26pitch%3D0%26thumbfov%3D100!7i13312!8i6656"sv;
    auto url = URL::Parser::basic_parse(streetview_url);
    EXPECT_EQ(url->serialize(), streetview_url);
}

TEST_CASE(ipv6_address)
{
    {
        constexpr auto ipv6_url = "http://[::1]/index.html"sv;
        auto url = URL::Parser::basic_parse(ipv6_url);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialized_host(), "[::1]"sv);
        EXPECT_EQ(url->to_string(), ipv6_url);
    }

    {
        constexpr auto ipv6_url = "http://[0:f:0:0:f:f:0:0]/index.html"sv;
        auto url = URL::Parser::basic_parse(ipv6_url);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialized_host(), "[0:f::f:f:0:0]"sv);
        EXPECT_EQ(url->to_string(), "http://[0:f::f:f:0:0]/index.html"sv);
    }

    {
        constexpr auto ipv6_url = "https://[2001:0db8:85a3:0000:0000:8a2e:0370:7334]/index.html"sv;
        auto url = URL::Parser::basic_parse(ipv6_url);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialized_host(), "[2001:db8:85a3::8a2e:370:7334]"sv);
        EXPECT_EQ(url->to_string(), "https://[2001:db8:85a3::8a2e:370:7334]/index.html"sv);
    }

    {
        constexpr auto bad_ipv6_url = "https://[oops]/index.html"sv;
        auto url = URL::Parser::basic_parse(bad_ipv6_url);
        EXPECT_EQ(url.has_value(), false);
    }
}

TEST_CASE(ipv4_address)
{
    {
        constexpr auto ipv4_url = "http://127.0.0.1/index.html"sv;
        auto url = URL::Parser::basic_parse(ipv4_url);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialized_host(), "127.0.0.1"sv);
    }

    {
        constexpr auto ipv4_url = "http://0x.0x.0"sv;
        auto url = URL::Parser::basic_parse(ipv4_url);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialized_host(), "0.0.0.0"sv);
    }

    {
        constexpr auto bad_ipv4_url = "https://127..0.0.1"sv;
        auto url = URL::Parser::basic_parse(bad_ipv4_url);
        EXPECT(!url.has_value());
    }

    {
        constexpr auto ipv4_url = "http://256"sv;
        auto url = URL::Parser::basic_parse(ipv4_url);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialized_host(), "0.0.1.0"sv);
    }

    {
        constexpr auto ipv4_url = "http://888888888"sv;
        auto url = URL::Parser::basic_parse(ipv4_url);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialized_host(), "52.251.94.56"sv);
    }

    {
        constexpr auto ipv4_url = "http://9111111111"sv;
        auto url = URL::Parser::basic_parse(ipv4_url);
        EXPECT(!url.has_value());
    }
}

TEST_CASE(username_and_password)
{
    {
        constexpr auto url_with_username_and_password = "http://username:password@test.com/index.html"sv;
        auto url = URL::Parser::basic_parse(url_with_username_and_password);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialized_host(), "test.com"sv);
        EXPECT_EQ(url->username(), "username"sv);
        EXPECT_EQ(url->password(), "password"sv);
    }

    {
        constexpr auto url_with_percent_encoded_credentials = "http://username%21%24%25:password%21%24%25@test.com/index.html"sv;
        auto url = URL::Parser::basic_parse(url_with_percent_encoded_credentials);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialized_host(), "test.com"sv);
        EXPECT_EQ(url->username(), "username%21%24%25");
        EXPECT_EQ(url->password(), "password%21%24%25");
        EXPECT_EQ(URL::percent_decode(url->username()), "username!$%"sv);
        EXPECT_EQ(URL::percent_decode(url->password()), "password!$%"sv);
    }

    {
        auto const& username = MUST(String::repeated('a', 50000));
        auto const& url_with_long_username = MUST(String::formatted("http://{}:@test.com/index.html", username));
        auto url = URL::Parser::basic_parse(url_with_long_username);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialized_host(), "test.com"sv);
        EXPECT_EQ(url->username(), username);
        EXPECT(url->password().is_empty());
    }

    {
        auto const& password = MUST(String::repeated('a', 50000));
        auto const& url_with_long_password = MUST(String::formatted("http://:{}@test.com/index.html", password));
        auto url = URL::Parser::basic_parse(url_with_long_password);
        EXPECT(url.has_value());
        EXPECT_EQ(url->serialized_host(), "test.com"sv);
        EXPECT(url->username().is_empty());
        EXPECT_EQ(url->password(), password);
    }
}

TEST_CASE(non_ascii_userinfo)
{
    {
        auto url = URL::Parser::basic_parse("http://é@é"sv);
        EXPECT(url.has_value());
        EXPECT_EQ(url->username(), "%C3%A9"sv);
        EXPECT(url->password().is_empty());
        EXPECT_EQ(url->serialized_host(), "xn--9ca"sv);
    }

    {
        auto url = URL::Parser::basic_parse("http://é@example.com"sv);
        EXPECT(url.has_value());
        EXPECT_EQ(url->username(), "%C3%A9"sv);
        EXPECT(url->password().is_empty());
        EXPECT_EQ(url->serialized_host(), "example.com"sv);
    }
}

TEST_CASE(ascii_only_url)
{
    {
        constexpr auto upper_case_url = "HTTP://EXAMPLE.COM:80/INDEX.HTML#FRAGMENT"sv;
        auto url = URL::Parser::basic_parse(upper_case_url);
        EXPECT(url.has_value());
        EXPECT_EQ(url->scheme(), "http");
        EXPECT_EQ(url->serialized_host(), "example.com"sv);
        EXPECT_EQ(url->to_byte_string(), "http://example.com/INDEX.HTML#FRAGMENT");
    }

    {
        constexpr auto mixed_case_url = "hTtP://eXaMpLe.CoM:80/iNdEx.HtMl#fRaGmEnT"sv;
        auto url = URL::Parser::basic_parse(mixed_case_url);
        EXPECT(url.has_value());
        EXPECT_EQ(url->scheme(), "http");
        EXPECT_EQ(url->serialized_host(), "example.com"sv);
        EXPECT_EQ(url->to_byte_string(), "http://example.com/iNdEx.HtMl#fRaGmEnT");
    }
}

TEST_CASE(invalid_domain_code_points)
{
    {
        constexpr auto upper_case_url = "http://example%25.com"sv;
        auto url = URL::Parser::basic_parse(upper_case_url);
        EXPECT(!url.has_value());
    }

    {
        constexpr auto mixed_case_url = "http://thing\u0007y/'"sv;
        auto url = URL::Parser::basic_parse(mixed_case_url);
        EXPECT(!url.has_value());
    }
}

TEST_CASE(same_site)
{
    auto opaque_origin = URL::Origin::create_opaque();
    auto second_opaque_origin = URL::Origin::create_opaque();

    auto site1_https_url = URL::Parser::basic_parse("https://www.ladybird.org"sv).value();
    auto site1_https_second_url = URL::Parser::basic_parse("https://www.ladybird.org/some/file/path"sv).value();
    auto site1_http_url = URL::Parser::basic_parse("http://www.ladybird.org"sv).value();

    auto site2_https_url = URL::Parser::basic_parse("https://www.serenityos.org"sv).value();

    EXPECT(!opaque_origin.is_same_site(second_opaque_origin));
    EXPECT(opaque_origin.is_same_site(opaque_origin));
    EXPECT(!opaque_origin.is_same_site(site1_https_url.origin()));

    EXPECT(site1_https_url.origin().is_same_site(site1_https_second_url.origin()));
    EXPECT(!site1_https_url.origin().is_same_site(site1_http_url.origin()));
    EXPECT(!site1_https_url.origin().is_same_site(site2_https_url.origin()));
}

TEST_CASE(same_origin_domain)
{
    auto opaque1 = URL::Origin::create_opaque();
    auto opaque2 = URL::Origin::create_opaque();

    // Opaque origins
    EXPECT(opaque1.is_same_origin_domain(opaque1));
    EXPECT(!opaque1.is_same_origin_domain(opaque2));

    auto https_origin = URL::Parser::basic_parse("https://www.ladybird.org"sv).value().origin();

    // Opaque and tuple origin
    EXPECT(!opaque1.is_same_origin_domain(https_origin));

    auto https_default = URL::Parser::basic_parse("https://www.ladybird.org"sv).value().origin();
    auto https_path = URL::Parser::basic_parse("https://www.ladybird.org/some/path"sv).value().origin();
    auto https_443 = URL::Parser::basic_parse("https://www.ladybird.org:443"sv).value().origin();
    auto https_444 = URL::Parser::basic_parse("https://www.ladybird.org:444"sv).value().origin();

    // Same scheme + host + effective port
    EXPECT(https_default.is_same_origin_domain(https_path));
    EXPECT(https_default.is_same_origin_domain(https_443));
    EXPECT(!https_default.is_same_origin_domain(https_444));

    auto http_origin = URL::Parser::basic_parse("http://www.ladybird.org"sv).value().origin();

    // Scheme mismatch

    EXPECT(!https_default.is_same_origin_domain(http_origin));

    auto other_host = URL::Parser::basic_parse("https://www.serenityos.org"sv).value().origin();
    auto subdomain = URL::Parser::basic_parse("https://sub.ladybird.org"sv).value().origin();

    // Host mismatch (no domain relaxation)
    EXPECT(!https_default.is_same_origin_domain(other_host));
    EXPECT(!https_default.is_same_origin_domain(subdomain));

    auto ip1 = URL::Parser::basic_parse("https://127.0.0.1"sv).value().origin();
    auto ip2 = URL::Parser::basic_parse("https://127.0.0.1:443"sv).value().origin();
    auto ip3 = URL::Parser::basic_parse("https://127.0.0.2"sv).value().origin();

    // IP literals
    EXPECT(ip1.is_same_origin_domain(ip2));
    EXPECT(!ip1.is_same_origin_domain(ip3));

    auto file1 = URL::Parser::basic_parse("file:///tmp/a.txt"sv).value().origin();
    auto file2 = URL::Parser::basic_parse("file:///tmp/b.txt"sv).value().origin();

    // File scheme
    EXPECT(!file1.is_same_origin_domain(file2));

    auto a_relaxed = URL::Origin { "https"_string, "a.ladybird.org"_string, 443, "ladybird.org"_string };
    auto b_relaxed = URL::Origin { "https"_string, "b.ladybird.org"_string, 443, "ladybird.org"_string };
    auto b_unrelaxed = URL::Parser::basic_parse("https://b.ladybird.org"sv).value().origin();
    auto c_relaxed = URL::Origin { "https"_string, "c.serenityos.org"_string, 443, "serenityos.org"_string };
    auto http_relaxed = URL::Origin { "http"_string, "a.ladybird.org"_string, 80, "ladybird.org"_string };

    // Origin domain
    EXPECT(a_relaxed.is_same_origin_domain(b_relaxed));
    EXPECT(!a_relaxed.is_same_origin_domain(b_unrelaxed));
    EXPECT(!a_relaxed.is_same_origin_domain(c_relaxed));
    EXPECT(!a_relaxed.is_same_origin_domain(http_relaxed));
    EXPECT(!opaque1.is_same_origin_domain(a_relaxed));
}

TEST_CASE(origin_hash_uses_same_origin_semantics)
{
    auto origin = URL::Origin { "https"_string, "a.ladybird.org"_string, 443 };
    auto origin_with_domain = URL::Origin { "https"_string, "a.ladybird.org"_string, 443, "ladybird.org"_string };

    EXPECT_EQ(origin, origin_with_domain);

    HashMap<URL::Origin, int> origins;
    origins.set(origin, 42);
    EXPECT_EQ(origins.get(origin_with_domain), Optional<int> { 42 });
}

// resource:// URLs are internal browser resources. They share a single tuple origin regardless
// of host, so that same-origin checks pass between any resource:// documents or worker scripts.
TEST_CASE(resource_url_origin)
{
    auto url_a = URL::Parser::basic_parse("resource://ladybird/pdfjs/web/viewer.html"sv).value();
    auto url_b = URL::Parser::basic_parse("resource://ladybird/pdfjs/build/pdf.worker.mjs"sv).value();
    auto url_c = URL::Parser::basic_parse("resource://icons/something.png"sv).value();

    // resource:// origins must be tuple origins, not opaque.
    EXPECT(!url_a.origin().is_opaque());

    // All resource:// URLs share the same origin regardless of host or path.
    EXPECT(url_a.origin().is_same_origin(url_b.origin()));
    EXPECT(url_a.origin().is_same_origin(url_c.origin()));

    // resource:// and https:// are never same-origin.
    auto https_origin = URL::Parser::basic_parse("https://ladybird.org"sv).value().origin();
    EXPECT(!url_a.origin().is_same_origin(https_origin));

    // resource:// and an opaque origin are never same-origin.
    EXPECT(!url_a.origin().is_same_origin(URL::Origin::create_opaque()));
}

TEST_CASE(file_url_origin_has_a_file_precursor)
{
    auto file_origin = URL::Parser::basic_parse("file:///home/user/page.html"sv).value().origin();
    EXPECT(file_origin.is_opaque_file_origin());
    EXPECT_EQ(file_origin.precursor_origin()->scheme(), "file"sv);
    EXPECT(!file_origin.precursor_origin()->precursor_origin().has_value());

    auto derived_origin = URL::Origin::create_an_opaque_origin(file_origin);
    EXPECT(!derived_origin.is_file_origin());
    EXPECT(derived_origin.precursor_origin()->is_same_origin(*file_origin.precursor_origin()));
}

TEST_CASE(authority_state_lots_of_at_symbols)
{
    auto many_at_symbols = MUST(String::repeated('@', 500'000));
    auto horror_url = MUST(String::formatted("ws::{}", many_at_symbols));
    EXPECT(!URL::Parser::basic_parse(horror_url).has_value());
}

TEST_CASE(host_is_loopback_or_localhost)
{
    auto host_of = [](StringView input) {
        auto url = URL::Parser::basic_parse(input);
        VERIFY(url.has_value());
        VERIFY(url->host().has_value());
        return url->host().value();
    };

    EXPECT(host_of("http://localhost"sv).is_loopback_or_localhost());
    EXPECT(host_of("http://localhost."sv).is_loopback_or_localhost());
    EXPECT(host_of("http://foo.localhost"sv).is_loopback_or_localhost());
    EXPECT(host_of("http://foo.localhost."sv).is_loopback_or_localhost());
    EXPECT(host_of("http://127.0.0.1"sv).is_loopback_or_localhost());
    EXPECT(host_of("http://127.255.255.255"sv).is_loopback_or_localhost());
    EXPECT(host_of("http://[::1]"sv).is_loopback_or_localhost());

    EXPECT(!host_of("http://localhost4"sv).is_loopback_or_localhost());
    EXPECT(!host_of("http://localhost6"sv).is_loopback_or_localhost());
    EXPECT(!host_of("http://localhost.example"sv).is_loopback_or_localhost());
    EXPECT(!host_of("http://126.255.255.255"sv).is_loopback_or_localhost());
    EXPECT(!host_of("http://128.0.0.1"sv).is_loopback_or_localhost());
    EXPECT(!host_of("http://[::2]"sv).is_loopback_or_localhost());
    EXPECT(!host_of("http://[::ffff:127.0.0.1]"sv).is_loopback_or_localhost());
    EXPECT(!host_of("http://[fe80::1]"sv).is_loopback_or_localhost());
    EXPECT(!host_of("http://example.com"sv).is_loopback_or_localhost());
    EXPECT(!host_of("http://0.0.0.0"sv).is_loopback_or_localhost());
}
