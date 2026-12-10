/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/LexicalPath.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TestCase.h>
#include <LibWebView/Settings.h>

static ByteString settings_path()
{
    return LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("test-dns-settings-{}.json", Core::System::getpid())).string();
}

static void remove_settings_file()
{
    if (FileSystem::exists(settings_path()))
        MUST(FileSystem::remove(settings_path(), FileSystem::RecursionMode::Disallowed));
}

static JsonValue custom_dns_settings(StringView type, Optional<StringView> path)
{
    JsonObject settings;
    settings.set("mode"sv, "custom"sv);
    settings.set("type"sv, type);
    settings.set("server"sv, "dns.example"sv);
    settings.set("port"sv, 443);
    if (path.has_value())
        settings.set("path"sv, *path);
    return settings;
}

TEST_CASE(a_server_asked_over_https_is_persistent)
{
    remove_settings_file();

    {
        auto settings = WebView::Settings::create(settings_path());
        EXPECT(settings.dns_settings().has<WebView::SystemDNS>());
        settings.set_dns_settings(WebView::DNSOverHTTPS { .server_address = "dns.example", .port = 8443, .path = "/profile/dns-query", .validate_dnssec_locally = true });
    }

    auto settings = WebView::Settings::create(settings_path());
    EXPECT(settings.dns_settings().has<WebView::DNSOverHTTPS>());
    auto const& server = settings.dns_settings().get<WebView::DNSOverHTTPS>();
    EXPECT_EQ(server.server_address, "dns.example"sv);
    EXPECT_EQ(server.port, 8443);
    EXPECT_EQ(server.path, "/profile/dns-query"sv);
    EXPECT(server.validate_dnssec_locally);
    remove_settings_file();
}

TEST_CASE(a_server_asked_over_https_needs_a_path)
{
    EXPECT(WebView::Settings::parse_dns_settings(custom_dns_settings("https"sv, "/dns-query"sv)).has<WebView::DNSOverHTTPS>());
    EXPECT(WebView::Settings::parse_dns_settings(custom_dns_settings("https"sv, {})).has<WebView::SystemDNS>());
    EXPECT(WebView::Settings::parse_dns_settings(custom_dns_settings("https"sv, "dns-query"sv)).has<WebView::SystemDNS>());
    // The path of a server that is asked another way is of no consequence.
    EXPECT(WebView::Settings::parse_dns_settings(custom_dns_settings("tls"sv, {})).has<WebView::DNSOverTLS>());
    EXPECT(WebView::Settings::parse_dns_settings(custom_dns_settings("udp"sv, "/dns-query"sv)).has<WebView::DNSOverUDP>());
}

TEST_CASE(exceptions_are_normalized_and_persistent)
{
    remove_settings_file();

    JsonArray entered;
    for (auto exception : { " Corp.Example "sv, "*.intranet.example"sv, ".home.arpa."sv, "corp.example"sv, "not a domain"sv, "a..b"sv, ""sv, "Büro.Example"sv, "xn--bro-hoa.example"sv, "wiki。corp。example。"sv })
        entered.must_append(exception);
    entered.must_append(42);

    auto exceptions = WebView::Settings::parse_dns_exceptions(entered);
    EXPECT_EQ(exceptions, (Vector<String> { "corp.example"_string, "intranet.example"_string, "home.arpa"_string, "xn--bro-hoa.example"_string, "wiki.corp.example"_string }));
    EXPECT(WebView::Settings::parse_dns_exceptions(JsonValue { "corp.example"sv }).is_empty());

    {
        auto settings = WebView::Settings::create(settings_path());
        EXPECT(settings.dns_exceptions().is_empty());
        settings.set_dns_exceptions(exceptions);
    }

    // They are kept with any server, and with none.
    auto settings = WebView::Settings::create(settings_path());
    EXPECT(settings.dns_settings().has<WebView::SystemDNS>());
    EXPECT_EQ(settings.dns_exceptions(), exceptions);
    remove_settings_file();
}

TEST_CASE(a_server_entered_under_auto_is_persistent_as_such)
{
    remove_settings_file();

    {
        auto settings = WebView::Settings::create(settings_path());
        EXPECT(!settings.dns_settings_are_automatic());
        settings.set_dns_settings(WebView::DNSOverTLS { .server_address = "dns.example", .port = 853, .validate_dnssec_locally = false }, false, true);
    }
    {
        auto settings = WebView::Settings::create(settings_path());
        EXPECT(settings.dns_settings().has<WebView::DNSOverTLS>());
        EXPECT(settings.dns_settings_are_automatic());

        // There is nothing to detect for the system resolver.
        settings.set_dns_settings(WebView::SystemDNS {}, false, true);
        EXPECT(!settings.dns_settings_are_automatic());
    }

    auto settings = WebView::Settings::create(settings_path());
    EXPECT(!settings.dns_settings_are_automatic());
    remove_settings_file();
}
