/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibTest/TestCase.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/PartitionedRequestServerClient.h>
#include <LibWebView/RequestServerManager.h>

namespace {

// One site gets a RequestServer of its own, and a site server with no clients left retires at once.
class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions& request_server_options, WebView::WebContentOptions&) override
    {
        browser_options.headless_mode = WebView::HeadlessMode::Test;
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        request_server_options.maximum_site_request_servers = 1;
        request_server_options.idle_site_request_server_timeout = AK::Duration::zero();
    }
};

WebView::NavigationRequestSites sites_of(StringView site)
{
    return { .top_level_site = Utf16String::from_utf8(site), .frame_site = Utf16String::from_utf8(site) };
}

NonnullRefPtr<WebView::PartitionedRequestServerClient> connect(WebView::BrowsingSession& session, Optional<WebView::NavigationRequestSites> sites, Optional<u64> performance_owner = {})
{
    return MUST(WebView::PartitionedRequestServerClient::connect(session, move(sites), performance_owner));
}

NonnullRefPtr<WebView::RequestServerInstance> instance_of(WebView::PartitionedRequestServerClient const& client)
{
    auto instance = WebView::RequestServerManager::the().instance_for_client(client.client_id());
    VERIFY(instance);
    return instance.release_nonnull();
}

}

TEST_CASE(a_navigation_client_uses_the_cookies_of_its_top_level_site_alone)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationClientCookies"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& session = WebView::Application::default_session();

    auto client = connect(session, WebView::NavigationRequestSites { .top_level_site = "https://a.example"_utf16, .frame_site = "https://b.example"_utf16 });
    auto instance = instance_of(*client);
    EXPECT(instance->has_navigation_client(client->client_id()));
    EXPECT(instance->navigation_client_may_use_cookies_under(client->client_id(), "https://a.example"_utf16));
    EXPECT(!instance->navigation_client_may_use_cookies_under(client->client_id(), "https://b.example"_utf16));

    // A client for requests without a network partition key uses the RequestServer with no site, and no site's cookies.
    auto keyless_client = connect(session, {});
    auto keyless_instance = instance_of(*keyless_client);
    EXPECT(!keyless_instance->site().has_value());
    EXPECT(!keyless_instance->navigation_client_may_use_cookies_under(keyless_client->client_id(), "https://a.example"_utf16));
}

TEST_CASE(a_navigation_client_names_the_tab_charged_for_its_network_usage)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationClientPerformanceOwner"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& session = WebView::Application::default_session();

    auto client = connect(session, sites_of("https://a.example"sv), 7);
    EXPECT_EQ(instance_of(*client)->navigation_client_performance_owner(client->client_id()), Optional<u64> { 7 });

    auto client_of_no_tab = connect(session, sites_of("https://a.example"sv));
    EXPECT(!instance_of(*client_of_no_tab)->navigation_client_performance_owner(client_of_no_tab->client_id()).has_value());
}

TEST_CASE(navigation_clients_of_sites_that_share_a_request_server_stay_apart)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationClientFallback"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& session = WebView::Application::default_session();

    auto a_client = connect(session, sites_of("https://a.example"sv));
    EXPECT_EQ(instance_of(*a_client)->site(), Optional<Utf16String> { "https://a.example"_utf16 });

    // With the one site server taken, the other sites share the RequestServer with no site, each with a client of its own.
    auto b_client = connect(session, sites_of("https://b.example"sv));
    auto c_client = connect(session, sites_of("https://c.example"sv));
    auto shared_instance = instance_of(*b_client);
    EXPECT(!shared_instance->site().has_value());
    EXPECT_EQ(instance_of(*c_client).ptr(), shared_instance.ptr());
    EXPECT_NE(b_client->client_id(), c_client->client_id());
    EXPECT(shared_instance->navigation_client_may_use_cookies_under(b_client->client_id(), "https://b.example"_utf16));
    EXPECT(!shared_instance->navigation_client_may_use_cookies_under(b_client->client_id(), "https://c.example"_utf16));
}

TEST_CASE(the_same_site_in_two_sessions_gets_two_navigation_clients)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationClientSessions"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& regular_session = WebView::Application::default_session();
    auto private_session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);

    auto regular_client = connect(regular_session, sites_of("https://a.example"sv));
    auto private_client = connect(*private_session, sites_of("https://a.example"sv));
    EXPECT_NE(regular_client->client_id(), private_client->client_id());
    EXPECT_NE(instance_of(*regular_client).ptr(), instance_of(*private_client).ptr());
    EXPECT_EQ(app->session_for_request_server_client(private_client->client_id()).ptr(), private_session.ptr());
}

TEST_CASE(a_site_request_server_lives_while_its_navigation_client_does)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationClientLifetime"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& session = WebView::Application::default_session();

    RefPtr client = connect(session, sites_of("https://a.example"sv));
    auto instance = instance_of(*client);

    // With no idle delay, a server that counted no client would retire at the next turn of the event loop.
    bool turned = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(50), [&] { turned = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return turned; });
    EXPECT(!instance->is_retired());

    client = nullptr;
    Core::EventLoop::current().spin_until([&] { return instance->is_retired(); });
}

TEST_CASE(a_site_stays_on_the_fallback_request_server_until_its_last_client_disconnects)
{
    Test::HeadlessTestEnvironment environment { "TestRequestServerFallbackLifetime"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& session = WebView::Application::default_session();

    RefPtr first = connect(session, sites_of("https://a.example"sv));
    auto dedicated = instance_of(*first);
    auto site = sites_of("https://b.example"sv);
    RefPtr second = connect(session, site);
    auto shared = instance_of(*second);
    EXPECT(!shared->site().has_value());

    first = nullptr;
    Core::EventLoop::current().spin_until([&] { return dedicated->is_retired(); });
    RefPtr third = connect(session, site);
    EXPECT_EQ(instance_of(*third).ptr(), shared.ptr());

    second = nullptr;
    third = nullptr;
    Core::EventLoop::current().spin_until([&] { return shared->client_ids().is_empty(); });
    EXPECT_EQ(instance_of(*connect(session, site))->site(), site.top_level_site);
}
