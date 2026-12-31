/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <AK/MemoryStream.h>
#include <AK/Queue.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SharedImage.h>
#include <LibGfx/SystemTheme.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Decoder.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibURL/Site.h>
#include <LibWebCommon/FileAPI/SerializedBlobURLEntry.h>
#include <LibWebCommon/WebDriver/Response.h>
#include <LibWebView/Application.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

// Neither WebDriver nor the test harness drives this application, so its renderers get no HTTP-like cookie access.
class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options) override
    {
        browser_options.headless_mode = WebView::HeadlessMode::Test;
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        web_content_options.is_test_mode = WebView::IsTestMode::No;
        // Test results must not depend on the machine's GPU, which only test mode sees to by itself.
        web_content_options.force_cpu_painting = WebView::ForceCPUPainting::Yes;
    }
};

}

template<typename T>
static ErrorOr<T> decode_byte(u8 byte)
{
    FixedMemoryStream stream { ReadonlyBytes { &byte, 1 } };
    Queue<IPC::Attachment> attachments;
    IPC::Decoder decoder { stream, attachments };
    return decoder.decode<T>();
}

// A message with a cookie source, same-site attribute or same-site status that is not one of the known values is
// refused when it is decoded, so no handler ever sees such a value.
TEST_CASE(cookie_enums_refuse_unknown_values)
{
    EXPECT_EQ(MUST(decode_byte<HTTP::Cookie::Source>(0)), HTTP::Cookie::Source::NonHttp);
    EXPECT_EQ(MUST(decode_byte<HTTP::Cookie::Source>(1)), HTTP::Cookie::Source::Http);
    EXPECT(decode_byte<HTTP::Cookie::Source>(2).is_error());

    EXPECT_EQ(MUST(decode_byte<HTTP::Cookie::SameSite>(3)), HTTP::Cookie::SameSite::Lax);
    EXPECT(decode_byte<HTTP::Cookie::SameSite>(4).is_error());

    EXPECT_EQ(MUST(decode_byte<HTTP::Cookie::SameSiteStatus>(1)), HTTP::Cookie::SameSiteStatus::SameSite);
    EXPECT(decode_byte<HTTP::Cookie::SameSiteStatus>(2).is_error());
}

// The same goes for the type tag of a WebDriver response and of a shared image.
TEST_CASE(type_tags_refuse_unknown_values)
{
    EXPECT(decode_byte<Web::WebDriver::Response>(2).is_error());
#ifndef AK_OS_MACOS
    EXPECT(decode_byte<Gfx::SharedImage>(3).is_error());
#endif
}

// A renderer must not read or write cookies the way an HTTP response or WebDriver does: that would expose and let it
// replace the HttpOnly cookies of every site. RequestServer handles the cookies of HTTP traffic itself, so the UI process
// treats such a request from a renderer as misbehavior and terminates it, and the cookie jar stays untouched.

TEST_CASE(renderer_cookie_access)
{
    Test::HeadlessTestEnvironment environment { "TestRendererCookieAccess"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto victim_url = URL::Parser::basic_parse("https://victim.example/"sv).release_value();

    // The messages below go straight to the UI process's handlers, which only need the view's page to be assigned. A
    // view may be given a spare process that finished its initial load before the view existed, so there is no load
    // to wait for.
    auto create_view = [&] {
        return WebView::HeadlessWebView::create(theme, { 800, 600 });
    };

    auto victim_cookie_value = [&](WebView::CookieJar& cookie_jar, StringView name = "session"sv) -> Optional<String> {
        for (auto const& cookie : cookie_jar.get_all_cookies_webdriver(victim_url)) {
            if (cookie.name == name)
                return cookie.value;
        }
        return {};
    };

    auto view = create_view();
    auto& cookie_jar = *view->page().client().session().cookie_jar;
    cookie_jar.set_cookie(victim_url, HTTP::Cookie::ParsedCookie { .name = "session"_string, .value = "secret"_string, .http_only_attribute_present = true }, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());
    VERIFY(victim_cookie_value(cookie_jar) == "secret"sv);

    // Script reaches cookies through a document the process hosts, and only those of such a document's origin. Any
    // other access sees and changes nothing, but is not misbehavior: a document can outlive the UI process's record
    // of it.
    cookie_jar.set_cookie(victim_url, HTTP::Cookie::ParsedCookie { .name = "visible"_string, .value = "secret"_string }, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto page_environment_id = view->traversable().active_document().relevant_global_object().relevant_settings_object().id();
    // A source that is neither of the known ones gets no more access than a non-HTTP one.
    auto unknown_source = static_cast<HTTP::Cookie::Source>(2);
    for (auto const& environment_id : { Web::HTML::EnvironmentId::generate(), page_environment_id }) {
        VERIFY(stub.did_request_cookie(page_id, environment_id, victim_url, HTTP::Cookie::Source::NonHttp).cookie().cookie.is_empty());
        VERIFY(stub.did_request_cookie(page_id, environment_id, victim_url, unknown_source).cookie().cookie.is_empty());
        VERIFY(stub.did_request_all_cookies_cookiestore(page_id, environment_id, victim_url).cookies().is_empty());
        stub.did_set_cookie(page_id, environment_id, victim_url, HTTP::Cookie::ParsedCookie { .name = "visible"_string, .value = "attacker"_string }, HTTP::Cookie::Source::NonHttp);
        stub.did_set_cookie(page_id, environment_id, victim_url, HTTP::Cookie::ParsedCookie { .name = "visible"_string, .value = "changed"_string }, unknown_source);
        VERIFY(victim_cookie_value(cookie_jar, "visible"sv) == "secret"sv);
    }

    // The cookie jar also takes such a source as a non-HTTP one.
    cookie_jar.set_cookie(victim_url, HTTP::Cookie::ParsedCookie { .name = "session"_string, .value = "changed"_string }, unknown_source, {}, HTTP::Cookie::SameSiteContext::same_site());
    cookie_jar.set_cookie(victim_url, HTTP::Cookie::ParsedCookie { .name = "http-only"_string, .value = "changed"_string, .http_only_attribute_present = true }, unknown_source, {}, HTTP::Cookie::SameSiteContext::same_site());
    HTTP::Cookie::SameSiteContext const cross_site_navigation { .status = HTTP::Cookie::SameSiteStatus::CrossSite, .is_top_level_navigation = true };
    cookie_jar.set_cookie(victim_url, HTTP::Cookie::ParsedCookie { .name = "cross-site-http"_string, .value = "value"_string }, HTTP::Cookie::Source::Http, {}, cross_site_navigation);
    cookie_jar.set_cookie(victim_url, HTTP::Cookie::ParsedCookie { .name = "cross-site"_string, .value = "changed"_string }, unknown_source, {}, cross_site_navigation);
    VERIFY(victim_cookie_value(cookie_jar) == "secret"sv);
    VERIFY(!victim_cookie_value(cookie_jar, "http-only"sv).has_value());
    VERIFY(victim_cookie_value(cookie_jar, "cross-site-http"sv) == "value"sv);
    VERIFY(!victim_cookie_value(cookie_jar, "cross-site"sv).has_value());

    // A blob URL entry has the origin of the environment that added it, and only that origin revokes it.
    auto& blob_url_store = *view->page().client().session().blob_url_store;
    Web::FileAPI::SerializedBlobURLEntry victim_entry { .object = Web::FileAPI::SerializedBlobURLEntry::MediaSource {}, .origin = victim_url.origin(), .environment_policy_container = {} };
    auto victim_blob_url = blob_url_store.add_an_entry(victim_entry, { victim_url.origin() }, WeakPtr<WebView::WebContentClient> {}).url;
    for (auto const& environment_id : { Web::HTML::EnvironmentId::generate(), page_environment_id }) {
        if (auto forged_blob_url = stub.did_add_blob_url_entry(page_id, environment_id, victim_entry).url(); forged_blob_url.has_value()) {
            auto forged_entry = blob_url_store.resolve(*forged_blob_url, {});
            VERIFY(forged_entry.has_value() && !forged_entry->origin.is_same_origin(victim_url.origin()));
        }
        stub.did_remove_blob_url_entries(page_id, environment_id, { victim_blob_url });
        VERIFY(blob_url_store.resolve(victim_blob_url, {}).has_value());
    }

    auto expect_rejected = [&](StringView what, Function<void(WebContentClientStub&, Web::PageId)> send) {
        auto view = create_view();
        Optional<WebView::ViewImplementation::WebContentCrashReason> crash_reason;
        view->on_web_content_crashed = [&](auto reason) { crash_reason = reason; };

        send(static_cast<WebContentClientStub&>(view->page().client()), view->page().id());
        Core::EventLoop::current().spin_until([&]() { return crash_reason.has_value(); });

        if (crash_reason != WebView::ViewImplementation::WebContentCrashReason::RejectedIPC) {
            warnln("FAIL: {} was not rejected", what);
            VERIFY_NOT_REACHED();
        }
        VERIFY(victim_cookie_value(cookie_jar) == "secret"sv);
    };

    expect_rejected("reading cookies with the HTTP source"sv, [&](auto& stub, auto page_id) {
        VERIFY(stub.did_request_cookie(page_id, {}, victim_url, HTTP::Cookie::Source::Http).cookie().cookie.is_empty());
    });
    expect_rejected("reading all cookies for WebDriver"sv, [&](auto& stub, auto) {
        VERIFY(stub.did_request_all_cookies_webdriver(victim_url, {}).cookies().is_empty());
    });
    expect_rejected("storing a cookie with the HTTP source"sv, [&](auto& stub, auto page_id) {
        stub.did_set_cookie(page_id, {}, victim_url, HTTP::Cookie::ParsedCookie { .name = "session"_string, .value = "attacker"_string, .http_only_attribute_present = true }, HTTP::Cookie::Source::Http);
    });
    expect_rejected("reading a named cookie for WebDriver"sv, [&](auto& stub, auto) {
        VERIFY(!stub.did_request_named_cookie(victim_url, "session"_string).cookie().has_value());
    });
    expect_rejected("deleting all cookies of a URL"sv, [&](auto& stub, auto page_id) {
        auto transport = MUST(IPC::Transport::create_paired());
        auto request = make<Messages::WebContentClient::DidRequestDeleteAllCookies>(page_id, victim_url);
        request->set_request_id(1);
        request->set_reply_poster(IPC::ThreadSafeMessagePoster::create(*transport.local));
        VERIFY(!MUST(stub.handle(move(request))));
    });
    expect_rejected("updating a cookie by its identity"sv, [&](auto& stub, auto) {
        auto cookie = cookie_jar.get_all_cookies_webdriver(victim_url).first();
        cookie.value = "attacker"_string;
        stub.did_update_cookie(move(cookie));
    });

    auto victim_site = URL::Site::serialize_for_partitioning(victim_url.origin()).release_value();
    expect_rejected("creating a RequestServer client for an unauthorized site"sv, [&](auto& stub, auto) {
        VERIFY(!stub.did_lose_request_server_connection(victim_site).end().has_value());
    });

    // No renderer may create a RequestServer client of a navigation's destination site, not even the one running it.
    auto navigation_view = create_view();
    auto& navigation_stub = static_cast<WebContentClientStub&>(navigation_view->page().client());
    auto loader = WebView::NavigationLoader::create(Web::HTML::NavigationPopulationRequest {
        .navigable_id = navigation_view->traversable().id(),
        .history_entry = {},
        .source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document(),
        .target_snapshot_params = {},
        .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
        .history_handling = Web::HTML::HistoryHandlingBehavior::Push,
        .user_involvement = Web::HTML::UserNavigationInvolvement::None,
        .navigation_id = "navigation"_utf16,
        .navigation_timing_type = Web::Bindings::NavigationTimingType::Navigate,
    });
    navigation_view->traversable().set_ongoing_navigation({
        .url = victim_url,
        .navigation_id = "navigation"_utf16,
        .state = WebView::CanonicalNavigation::Populating { loader },
        .page = &navigation_view->page(),
    });
    expect_rejected("using another renderer's navigation to create a RequestServer client"sv, [&](auto& stub, auto) {
        VERIFY(!stub.did_lose_request_server_connection(victim_site).end().has_value());
    });
    VERIFY(navigation_stub.did_lose_request_server_connection({}).end().has_value());
    Optional<WebView::ViewImplementation::WebContentCrashReason> crash_reason;
    navigation_view->on_web_content_crashed = [&](auto reason) { crash_reason = reason; };
    VERIFY(!navigation_stub.did_lose_request_server_connection(victim_site).end().has_value());
    Core::EventLoop::current().spin_until([&]() { return crash_reason.has_value(); });
    VERIFY(crash_reason == WebView::ViewImplementation::WebContentCrashReason::RejectedIPC);

    outln("PASS: renderers cannot read, store or update cookies the way HTTP responses and WebDriver do, nor reach another origin's cookies or blob URL entries");
}

TEST_CASE(cookie_access_ignores_claimed_blob_url_entries)
{
    Test::HeadlessTestEnvironment environment { "TestRendererCookieAccessBlobURLs"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto origin = URL::Parser::basic_parse("https://a.example/"sv)->origin();
    WebView::CanonicalWorkerEnvironmentSettingsObject settings {
        { .origin = origin, .creation_url = URL::Parser::basic_parse("https://a.example/worker.js"sv).release_value(), .top_level_origin = origin, .has_cross_site_ancestor = false, .is_secure_context = true, .is_part_of_the_browser = false, .site_for_cookies = origin },
        Web::HTML::EnvironmentId::generate(),
    };
    auto blob_url_claiming_origin = [&](StringView url) {
        auto blob_url = URL::Parser::basic_parse(url).release_value();
        blob_url.set_blob_url_entry(URL::BlobURLEntry { .object = URL::BlobURLEntry::MediaSource {}, .environment = { .origin = origin } });
        return blob_url;
    };

    EXPECT(settings.may_use_cookies_of(blob_url_claiming_origin("blob:https://a.example/0e2c6c0e-4c55-4c1b-9a43-6c8d0f1c5e2b"sv)));
    EXPECT(!settings.may_use_cookies_of(blob_url_claiming_origin("blob:https://victim.example/0e2c6c0e-4c55-4c1b-9a43-6c8d0f1c5e2b"sv)));
}
