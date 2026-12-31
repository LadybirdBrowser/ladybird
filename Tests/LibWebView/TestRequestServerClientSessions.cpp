/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/LexicalPath.h>
#include <LibCore/Directory.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibGfx/SystemTheme.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/RequestControlClient.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebSocket/WebSocket.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/HSTSStore.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/PartitionedRequestServerClient.h>
#include <LibWebView/ProcessManager.h>
#include <LibWebView/ProcessSnapshot.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/RequestServerSiteBindings.h>
#include <LibWebView/Settings.h>
#include <LibWebView/TabPerformanceMonitor.h>
#include <LibWebView/UIRequestSession.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WorkerAgentManager.h>

namespace {

class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions&) override
    {
        browser_options.headless_mode = WebView::HeadlessMode::Test;
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        browser_options.allow_popups = WebView::AllowPopups::Yes;
    }
};

class ZeroIdleTimeoutApplication : public TestApplication {
    WEB_VIEW_APPLICATION(ZeroIdleTimeoutApplication)

public:
    using TestApplication::TestApplication;

    virtual void create_platform_options(WebView::BrowserOptions& browser, WebView::RequestServerOptions& server, WebView::WebContentOptions& content) override
    {
        TestApplication::create_platform_options(browser, server, content);
        server.idle_site_request_server_timeout = AK::Duration::zero();
    }
};

class QueuedWebSocket {
public:
    explicit QueuedWebSocket(WebView::BrowsingSession& session)
        : instance(MUST(WebView::RequestServerManager::the().instance_for_site(session, "http://a.example"_utf16)))
        , m_payload(MUST(ByteBuffer::create_zeroed(8 * MiB)))
    {
        auto const& site = *instance->site();
        Vector<RequestServer::SiteGrant> grants { { .top_level_site = site, .frame_site = site, .may_be_without_cross_site_ancestor = true, .may_be_same_site = true } };
        auto connection = MUST(WebView::RequestServerManager::the().connect_new_client(*instance, session, RequestServer::SiteBinding::Bound, site, grants));
        m_client = MUST(connection.end.connect<Requests::RequestClient>(connection.client_id));

        auto listener = MUST(Core::TCPServer::try_create());
        MUST(listener->listen(IPv4Address { 127, 0, 0, 1 }, 0));
        listener->on_ready_to_accept = [&] {
            auto socket = MUST(listener->accept());
            m_socket = socket.ptr();
            m_peer = MUST(WebSocket::WebSocket::accept(move(socket), {}));
            m_peer->on_message = [this](WebSocket::Message message) { m_received = message.release_data(); };
            m_peer->start();
        };

        auto url = URL::Parser::basic_parse(ByteString::formatted("ws://127.0.0.1:{}/", *listener->local_port())).release_value();
        HTTP::NetworkIsolationKey key { .top_level_site = site, .frame_site = site };
        auto websocket = m_client->websocket_connect(url, key, "http://a.example"sv, {}, {}, HTTP::HeaderList::create(), 0, {});
        VERIFY(Test::spin_until([&] { return websocket->ready_state() == Requests::WebSocket::ReadyState::Open; }));

        // Leave more than the TCP buffers can take, and read none of it until the last client is gone.
        m_socket->set_notifications_enabled(false);
        websocket->send(m_payload, false);
        VERIFY(websocket->finishing_size() > 0);
    }

    int client_id() const { return m_client->request_server_client_id(); }

    void disconnect()
    {
        m_client->finish_websockets(MonotonicTime::now() + AK::Duration::from_seconds(10));
        m_client->shutdown();
        VERIFY(Test::spin_until([&] { return !instance || !instance->has_client(client_id()); }));
    }

    void expect_waiting()
    {
        VERIFY(Test::spin_until([&] { return !instance || instance->client_ids().is_empty(); }));
        EXPECT(!Test::spin_until([&] { return !instance; }, AK::Duration::from_milliseconds(100)));
        EXPECT(m_received.is_empty());
    }

    void expect_delivery()
    {
        VERIFY(m_peer->ready_state() == WebSocket::ReadyState::Open);
        m_socket->set_notifications_enabled(true);
        EXPECT(Test::spin_until([&] { return !m_received.is_empty() || m_peer->ready_state() == WebSocket::ReadyState::Closed; }));
        EXPECT(m_received == m_payload);
    }

    void expect_delivery_and_retirement()
    {
        expect_delivery();
        EXPECT(Test::spin_until([&] { return !instance; }));
    }

    // A strong reference would keep the UI client connected even after retirement.
    WeakPtr<WebView::RequestServerInstance> instance;

private:
    RefPtr<Requests::RequestClient> m_client;
    Core::TCPSocket* m_socket { nullptr };
    RefPtr<WebSocket::WebSocket> m_peer;
    ByteBuffer m_payload;
    ByteBuffer m_received;
};

class DownloadDialogApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(DownloadDialogApplication)

public:
    using Test::HeadlessApplication::HeadlessApplication;

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options) override
    {
        browser_options.headless_mode.clear();
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        web_content_options.is_test_mode = WebView::IsTestMode::Yes;
    }

    virtual NonnullRefPtr<Core::Promise<ByteString>> ask_user_for_download_path(ByteString const&) const override { return path; }
    virtual void display_error_dialog(StringView message) const override { error = MUST(String::from_utf8(message)); }

    NonnullRefPtr<Core::Promise<ByteString>> path = Core::Promise<ByteString>::construct();
    mutable String error;
};

// Connects a new RequestServer client the way the UI process does for its helpers, and asks RequestServer which ID
// it gave the client. The clients stay connected until the test ends, as RequestServer reuses the IDs of closed ones.
Vector<NonnullRefPtr<Requests::RequestClient>> s_clients;

int client_id_of(Requests::RequestClient& client)
{
    return client.request_server_client_id();
}

Optional<int> ui_request_client_id(WebView::UIRequestSession session)
{
    auto url = URL::Parser::basic_parse("http://127.0.0.1/"sv).release_value();
    auto request = session.start_request("GET"sv, url, HTTP::HeaderList::create(), {}, HTTP::CacheMode::NoStore, HTTP::Cookie::IncludeCredentials::No);
    if (!request)
        return {};
    auto id = request->request_server_client_id();
    request->stop();
    return id;
}

int connect_request_server_client(WebView::BrowsingSession& session)
{
    auto connection = MUST(WebView::connect_new_request_server_client(session, RequestServer::SiteBinding::Bound));
    s_clients.append(MUST(connection.end.connect<Requests::RequestClient>(connection.client_id)));
    return connection.client_id;
}

ErrorOr<NonnullRefPtr<WebView::Extension>, String> load_test_extension(TestApplication& app, StringView parent_directory, StringView optional_permissions)
{
    auto directory = ByteString::formatted("{}/extension", parent_directory);
    MUST(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes));
    auto write_file = [&](StringView name, StringView contents) {
        auto file = MUST(Core::File::open(ByteString::formatted("{}/{}", directory, name), Core::File::OpenMode::Write));
        MUST(file->write_until_depleted(contents.bytes()));
    };
    auto manifest = ByteString::formatted(R"({{ "manifest_version": 2, "name": "Test", "version": "1.0", "optional_permissions": [{}], "web_accessible_resources": ["page.html"] }})", optional_permissions);
    write_file("manifest.json"sv, manifest);
    write_file("page.html"sv, "<title>ready</title>"sv);
    return app.load_extension(directory);
}

void load_extension_page(WebView::HeadlessWebView& view, WebView::Extension const& extension)
{
    view.load_from_browser_ui(extension.base_url().complete_url("page.html"sv).release_value());
    VERIFY(Test::spin_until([&] { return view.title() == "ready"sv; }));
}

// Loads a page that a link covers, and chooses to save the link from its context menu.
void save_link_as(WebView::HeadlessWebView& view)
{
    view.load_html(R"(<!DOCTYPE html>
        <a href="https://example.test/file" style="position: fixed; inset: 0">file</a>
        <script>document.title = "loaded";</script>)"sv);
    VERIFY(Test::spin_until([&] { return view.title() == "loaded"sv; }));

    Optional<WebView::ContextMenuRequest> menu;
    view.on_request_context_menu = [&](WebView::ContextMenuRequest const& request) { menu = request; };
    for (auto type : { Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp }) {
        view.enqueue_input_event(Web::MouseEvent {
            .type = type,
            .position = { 50, 50 },
            .screen_position = { 50, 50 },
            .button = Web::UIEvents::MouseButton::Secondary,
            .buttons = type == Web::MouseEvent::Type::MouseDown ? Web::UIEvents::MouseButton::Secondary : Web::UIEvents::MouseButton::None,
            .browser_data = nullptr,
        });
    }
    VERIFY(Test::spin_until([&] { return menu.has_value(); }));
    view.on_request_context_menu = nullptr;
    view.do_context_menu_navigation_action(menu->id, WebView::ContextMenuNavigationTarget::Link, WebView::ContextMenuNavigationAction::SaveAs);
}

}

TEST_CASE(accepting_a_save_dialog_after_the_private_session_ends_reports_cancellation)
{
    Test::HeadlessTestEnvironment environment { "TestPrivateDownloadDialog"sv };
    auto app = TRY_OR_FAIL(environment.create_application<DownloadDialogApplication>());
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string()));
    {
        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
        save_link_as(*view);
    }
    Core::EventLoop::current().spin_until([] { return !WebView::Application::private_session_if_open(); });
    auto next_session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
    app->path->resolve(LexicalPath::join(environment.directory(), "file"sv).string());
    EXPECT_EQ(app->error, "The download was canceled because the private browsing session ended."sv);
    EXPECT(app->file_downloader().downloads_of_session(WebView::IsPrivate::Yes).is_empty());
}

TEST_CASE(resetting_private_browsing_cancels_a_save_dialog_even_if_its_view_is_still_open)
{
    Test::HeadlessTestEnvironment environment { "TestResetPrivateDownloadDialog"sv };
    auto app = TRY_OR_FAIL(environment.create_application<DownloadDialogApplication>());
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string()));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
    save_link_as(*view);
    app->reset_private_browsing_session();
    auto next_session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
    app->path->resolve(LexicalPath::join(environment.directory(), "file"sv).string());
    EXPECT_EQ(app->error, "The download was canceled because the private browsing session ended."sv);
    EXPECT(app->file_downloader().downloads_of_session(WebView::IsPrivate::Yes).is_empty());
}

TEST_CASE(request_server_snapshots_report_session_privacy)
{
    Test::HeadlessTestEnvironment environment { "TestRequestServerSnapshots"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto& manager = WebView::Application::request_server_manager();
    auto& regular_session = WebView::Application::default_session();
    auto private_session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
    auto site = "https://example.com"_utf16;
    (void)TRY_OR_FAIL(manager.instance_for_site(regular_session, site));
    (void)TRY_OR_FAIL(manager.instance_for_site(*private_session, site));
    (void)TRY_OR_FAIL(manager.browser_instance(*private_session));

    auto snapshots = WebView::process_snapshots(WebView::Application::process_manager());
    auto site_url = URL::Parser::basic_parse(site);
    auto has_request_server = [&](Optional<URL::URL> const& url, WebView::IsPrivate is_private) {
        auto match = snapshots.first_matching([&](auto const& snapshot) {
            return snapshot.type == WebView::ProcessType::RequestServer && snapshot.site_url == url && snapshot.is_private == is_private;
        });
        return match.has_value();
    };
    for (auto is_private : { WebView::IsPrivate::No, WebView::IsPrivate::Yes }) {
        EXPECT(has_request_server(site_url, is_private));
        EXPECT(has_request_server({}, is_private));
    }
}

TEST_CASE(request_servers_retire_when_the_private_session_ends)
{
    Test::HeadlessTestEnvironment environment { "TestPrivateSessionLifetime"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& manager = WebView::Application::request_server_manager();
    auto regular = TRY_OR_FAIL(manager.browser_instance(WebView::Application::default_session()));

    RefPtr<WebView::BrowsingSession> session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
    auto session_id = session->id();
    WebView::UIRequestSession ui_request(WebView::IsPrivate::Yes);
    EXPECT(ui_request_client_id(ui_request).has_value());
    auto browser = TRY_OR_FAIL(manager.browser_instance(*session));
    auto site = TRY_OR_FAIL(manager.instance_for_site(*session, "https://example.com"_utf16));
    EXPECT_EQ(WebView::Application::session_for_new_view(WebView::IsPrivate::Yes)->id(), session_id);

    session = nullptr;
    EXPECT(!WebView::Application::private_session_if_open());
    EXPECT(browser->is_retired());
    EXPECT(site->is_retired());
    EXPECT(!regular->is_retired());
    auto next_session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
    EXPECT_NE(next_session->id(), session_id);
    EXPECT(!ui_request_client_id(ui_request).has_value());
}

TEST_CASE(retiring_a_private_session_settles_pending_requests)
{
    Test::HeadlessTestEnvironment environment { "TestPrivateSessionRetirement"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& manager = WebView::Application::request_server_manager();
    RefPtr<WebView::BrowsingSession> session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
    auto instance = TRY_OR_FAIL(manager.browser_instance(*session));

    bool received = false;
    Test::PageServer server([&](StringView) -> Test::PageResponse {
        received = true;
        return { .hold = true };
    });
    auto request = instance->ui_client().start_request("GET"sv, server.url("127.0.0.1"sv, "/"sv), HTTP::Cookie::SameSiteContext::same_site());
    VERIFY(request);
    bool finished = false;
    request->set_buffered_request_finished_callback([&](auto, auto const&, auto const& error, auto const&...) {
        EXPECT(error.has_value());
        finished = true;
    });
    Core::EventLoop::current().spin_until([&] { return received; });

    auto estimate = manager.estimate_cache_size_accessed_since(UnixDateTime::earliest());
    auto clear = manager.clear_cache(UnixDateTime::earliest(), { .private_session_id = session->id() });
    // The only server here has no site. Website clears still have to wait for its Alt-Svc cache.
    auto website_clear = manager.clear_cache(UnixDateTime::earliest(), { .websites_only = true, .private_session_id = session->id() });
    EXPECT(!website_clear->is_resolved());
    session = nullptr;
    EXPECT(!instance->control_client().is_open());
    VERIFY(Test::spin_until([&] { return finished && estimate->is_resolved() && clear->is_resolved() && website_clear->is_resolved(); }));
    EXPECT(!instance->ui_client().is_open());
}

TEST_CASE(a_request_server_uses_the_cookies_of_its_own_clients_alone)
{
    Test::HeadlessTestEnvironment environment { "TestRequestServerCookies"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& manager = WebView::Application::request_server_manager();
    auto& session = WebView::Application::default_session();

    struct Site {
        URL::URL url;
        HTTP::Cookie::PartitionContext context;
        NonnullRefPtr<WebView::PartitionedRequestServerClient> client;
        NonnullRefPtr<WebView::RequestServerInstance> instance;
    };
    auto create_site = [&](StringView origin) -> Site {
        auto top_level_site = Utf16String::from_utf8(origin);
        auto client = MUST(WebView::PartitionedRequestServerClient::connect(session, WebView::NavigationRequestSites { .top_level_site = top_level_site, .frame_site = top_level_site }, {}));
        auto instance = MUST(manager.instance_for_site(session, top_level_site));
        return { URL::Parser::basic_parse(origin).release_value(), { .top_level_site = top_level_site }, client, instance };
    };
    auto a = create_site("https://a.example"sv);
    auto b = create_site("https://b.example"sv);
    auto browser_instance = MUST(manager.browser_instance(session));
    EXPECT_NE(a.instance.ptr(), b.instance.ptr());

    auto same_site = HTTP::Cookie::SameSiteContext::same_site();
    auto store = [&](WebView::RequestServerInstance& instance, int client_id, Site const& site, Optional<HTTP::Cookie::PartitionContext> context, StringView cookie) {
        instance.control_client().on_store_response_cookies_and_hsts_policy(client_id, site.url, context, same_site, { *HTTP::Cookie::parse_cookie(site.url, cookie) }, {});
    };
    auto retrieve = [&](WebView::RequestServerInstance& instance, int client_id, Site const& site, Optional<HTTP::Cookie::PartitionContext> context) {
        return instance.control_client().on_retrieve_http_cookie(client_id, site.url, context, same_site);
    };
    auto cookie_of = [&](Site const& site) {
        return session.cookie_jar->get_cookie(site.url, HTTP::Cookie::Source::Http, site.context, same_site);
    };

    store(*a.instance, a.client->client_id(), a, a.context, "name=a; HttpOnly; SameSite=Strict"sv);
    store(*b.instance, b.client->client_id(), b, b.context, "name=b; HttpOnly; SameSite=Strict"sv);
    EXPECT_EQ(retrieve(*a.instance, a.client->client_id(), a, a.context), "name=a"sv);
    EXPECT_EQ(retrieve(*b.instance, b.client->client_id(), b, b.context), "name=b"sv);

    auto a_ui_client_id = a.instance->ui_client().request_server_client_id();
    auto browser_ui_client_id = browser_instance->ui_client().request_server_client_id();
    for (auto client_id : { a_ui_client_id, browser_ui_client_id }) {
        auto& instance = client_id == a_ui_client_id ? *a.instance : *browser_instance;
        for (auto const& context : { Optional<HTTP::Cookie::PartitionContext> {}, Optional<HTTP::Cookie::PartitionContext> { a.context } }) {
            EXPECT_EQ(retrieve(instance, client_id, a, context), ""sv);
            store(instance, client_id, a, context, "name=changed"sv);
            EXPECT_EQ(cookie_of(a), "name=a"sv);
        }
    }

    for (auto client_id : { a.client->client_id(), a_ui_client_id, b.client->client_id(), b.instance->ui_client().request_server_client_id(), browser_ui_client_id }) {
        for (auto const& context : { Optional<HTTP::Cookie::PartitionContext> {}, Optional<HTTP::Cookie::PartitionContext> { a.context }, Optional<HTTP::Cookie::PartitionContext> { b.context } }) {
            EXPECT_NE(retrieve(*a.instance, client_id, b, context), "name=b"sv);
            store(*a.instance, client_id, b, context, "name=changed"sv);
            EXPECT_EQ(cookie_of(b), "name=b"sv);
        }
    }

    a.instance->control_client().on_client_disconnected(b.client->client_id());
    EXPECT_EQ(app->session_for_request_server_client(b.client->client_id()).ptr(), &session);
}

TEST_CASE(browser_requests_apply_hsts_before_selecting_a_site)
{
    Test::HeadlessTestEnvironment environment { "TestBrowserRequestHSTS"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto& store = *WebView::Application::default_session().hsts_store;
    store.store_policy("example.test"_string, { AK::Duration::from_seconds(600), false });
    store.store_policy("expired.test"_string, { AK::Duration::from_seconds(-1), false });
    store.store_policy("localhost"_string, { AK::Duration::from_seconds(600), true });
    store.store_policy("127.0.0.1"_string, { AK::Duration::from_seconds(600), false });

    auto check = [](StringView input, StringView expected) {
        WebView::UIRequestSession session { WebView::IsPrivate::No };
        auto url = URL::Parser::basic_parse(input).release_value();
        auto request = session.start_request("GET"sv, url, HTTP::HeaderList::create(), {}, HTTP::CacheMode::NoStore, HTTP::Cookie::IncludeCredentials::No);
        VERIFY(request);
        request->stop();
        EXPECT_EQ(url.serialize(), expected);
    };
    check("http://example.test/"sv, "https://example.test/"sv);
    check("http://example.test:80/"sv, "https://example.test/"sv);
    check("http://example.test.:8080/list"sv, "https://example.test.:8080/list"sv);
    check("http://sub.example.test/"sv, "http://sub.example.test/"sv);
    check("http://expired.test/"sv, "http://expired.test/"sv);
    check("http://127.0.0.1/"sv, "http://127.0.0.1/"sv);
    check("http://localhost/"sv, "http://localhost/"sv);
    check("http://sub.localhost/"sv, "http://sub.localhost/"sv);
    check("http://localhost./"sv, "http://localhost./"sv);
    check("http://sub.localhost./"sv, "http://sub.localhost./"sv);
}

TEST_CASE(only_the_request_server_of_a_permitted_host_gets_its_cookies_for_an_extension)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionCookies"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& manager = WebView::Application::request_server_manager();
    auto& session = WebView::Application::default_session();

    auto extension = TRY_OR_FAIL(load_test_extension(*app, environment.directory(), R"("https://a.example/*", "https://b.example/*")"sv));
    constexpr auto a_permission = R"({"permissions":[],"origins":["https://a.example/*"]})"sv;
    constexpr auto b_permission = R"({"permissions":[],"origins":["https://b.example/*"]})"sv;
    TRY_OR_FAIL(app->extension_registry().change_granted_permissions(*extension, a_permission, true));

    auto view = Test::create_view();
    load_extension_page(*view, *extension);
    auto& bindings = view->page().client().request_server_site_bindings();

    auto a_url = URL::Parser::basic_parse("https://a.example/"sv).release_value();
    auto b_url = URL::Parser::basic_parse("https://b.example/"sv).release_value();
    auto a_site = "https://a.example"_utf16;
    auto extension_site = URL::Site::serialize_for_partitioning(extension->base_url().origin()).release_value();
    HTTP::Cookie::PartitionContext a_context { .top_level_site = a_site };
    auto same_site = HTTP::Cookie::SameSiteContext::same_site();
    session.cookie_jar->set_cookie(a_url, *HTTP::Cookie::parse_cookie(a_url, "name=a; SameSite=Strict"sv), HTTP::Cookie::Source::Http, {}, same_site);
    session.cookie_jar->set_cookie(b_url, *HTTP::Cookie::parse_cookie(b_url, "name=b; SameSite=Strict"sv), HTTP::Cookie::Source::Http, {}, same_site);
    HTTP::Cookie::PartitionContext extension_context { .top_level_site = extension_site };
    session.cookie_jar->set_cookie(b_url, *HTTP::Cookie::parse_cookie(b_url, "third-party=b; SameSite=None; Secure"sv), HTTP::Cookie::Source::Http, extension_context, same_site);

    auto retrieve = [&](WebView::RequestServerInstance& instance, int client_id, URL::URL const& url, HTTP::Cookie::PartitionContext const& context) {
        return instance.control_client().on_retrieve_http_cookie(client_id, url, context, same_site);
    };
    auto store = [&](WebView::RequestServerInstance& instance, int client_id, URL::URL const& url, StringView cookie) {
        HTTP::HSTS::ParsedHSTSPolicy policy { .max_age = AK::Duration::from_seconds(1000), .include_sub_domains = false };
        instance.control_client().on_store_response_cookies_and_hsts_policy(client_id, url, a_context, same_site, { *HTTP::Cookie::parse_cookie(url, cookie) }, policy);
    };
    auto cookie_of_a = [&] {
        return session.cookie_jar->get_cookie(a_url, HTTP::Cookie::Source::Http, a_context, same_site);
    };

    auto own_client_id = *bindings.client_id_for(extension_site);
    auto own_instance = manager.instance_for_client(own_client_id);
    EXPECT(own_instance->site() == extension_site);
    EXPECT_EQ(retrieve(*own_instance, own_client_id, a_url, { .top_level_site = extension_site }), ""sv);
    EXPECT_EQ(retrieve(*own_instance, own_client_id, a_url, a_context), ""sv);

    EXPECT(!WebView::ExtensionWebRequests::connect_for_host_permission(bindings, b_url).has_value());
    auto connection = WebView::ExtensionWebRequests::connect_for_host_permission(bindings, a_url);
    VERIFY(connection.has_value());
    auto client_id = connection->client_id;
    auto a_instance = MUST(manager.instance_for_site(session, a_site));
    EXPECT_NE(a_instance.ptr(), own_instance.ptr());
    EXPECT_EQ(WebView::ExtensionWebRequests::extension_of_client(client_id).ptr(), extension.ptr());

    EXPECT_EQ(retrieve(*a_instance, client_id, a_url, a_context), "name=a"sv);
    store(*a_instance, client_id, a_url, "name=changed; SameSite=Strict"sv);
    EXPECT_EQ(cookie_of_a(), "name=changed"sv);
    EXPECT(!session.hsts_store->is_known_hsts_host("a.example"_string));

    TRY_OR_FAIL(app->extension_registry().change_granted_permissions(*extension, b_permission, true));
    EXPECT_EQ(retrieve(*a_instance, client_id, b_url, a_context), ""sv);
    EXPECT_EQ(retrieve(*a_instance, client_id, b_url, { .top_level_site = "https://b.example"_utf16 }), ""sv);
    store(*a_instance, client_id, b_url, "third-party=changed; SameSite=None; Secure"sv);
    EXPECT_EQ(retrieve(*own_instance, own_client_id, b_url, extension_context), "third-party=b"sv);

    // A request that runs while the permission is taken away goes on without the cookies.
    TRY_OR_FAIL(app->extension_registry().change_granted_permissions(*extension, a_permission, false));
    EXPECT_EQ(retrieve(*a_instance, client_id, a_url, a_context), ""sv);
    store(*a_instance, client_id, a_url, "name=late"sv);
    EXPECT_EQ(cookie_of_a(), "name=changed"sv);
    EXPECT(!WebView::ExtensionWebRequests::connect_for_host_permission(bindings, a_url).has_value());
}

TEST_CASE(a_request_server_that_only_an_extension_uses_ends_with_its_last_client)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionRequestServerLifetime"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& manager = WebView::Application::request_server_manager();

    auto extension = TRY_OR_FAIL(load_test_extension(*app, environment.directory(), "\"*://*/*\""sv));
    TRY_OR_FAIL(app->extension_registry().change_granted_permissions(*extension, R"({"permissions":[],"origins":["*://*/*"]})"sv, true));
    auto view = Test::create_view();
    load_extension_page(*view, *extension);
    auto& bindings = view->page().client().request_server_site_bindings();

    auto connect = [&](StringView url) {
        auto connection = WebView::ExtensionWebRequests::connect_for_host_permission(bindings, URL::Parser::basic_parse(url).release_value());
        VERIFY(connection.has_value());
        return connection;
    };
    auto a_connection = connect("https://a.example/"sv);
    auto b_connection = connect("https://b.example/"sv);
    auto a_client_id = a_connection->client_id;
    auto a_instance = manager.instance_for_client(a_client_id);
    auto b_instance = manager.instance_for_client(b_connection->client_id);
    EXPECT(a_instance->site() == "https://a.example"_utf16);
    EXPECT(b_instance->site() == "https://b.example"_utf16);

    // NB: One that a page used stays for another minute, which is longer than this waits.
    a_connection.clear();
    EXPECT(Test::spin_until([&] { return a_instance->is_retired(); }));
    EXPECT(!b_instance->is_retired());

    EXPECT(bindings.has_client(a_client_id));
    auto c_connection = connect("https://c.example/"sv);
    EXPECT(!bindings.has_client(a_client_id));
    EXPECT(bindings.has_client(b_connection->client_id));

    // Nothing would use a replacement for one that crashed.
    b_instance->control_client().shutdown();
    EXPECT(Test::spin_until([&] { return b_instance->is_retired(); }));
}

TEST_CASE(queued_websocket_outlives_the_last_host_permission_client)
{
    Test::HeadlessTestEnvironment environment { "TestHostPermissionWebSocket"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto extension = TRY_OR_FAIL(load_test_extension(*app, environment.directory(), R"("http://a.example/*")"sv));
    TRY_OR_FAIL(app->extension_registry().change_granted_permissions(*extension, R"({"permissions":[],"origins":["http://a.example/*"]})"sv, true));
    auto view = Test::create_view();
    load_extension_page(*view, *extension);
    auto& bindings = view->page().client().request_server_site_bindings();

    QueuedWebSocket page(WebView::Application::default_session());
    auto connection = WebView::ExtensionWebRequests::connect_for_host_permission(bindings, URL::Parser::basic_parse("http://a.example/"sv).release_value());
    VERIFY(connection.has_value());
    page.disconnect();
    EXPECT(page.instance && page.instance->has_client(connection->client_id));
    connection.clear();
    page.expect_waiting();
    page.expect_delivery_and_retirement();
}

TEST_CASE(queued_websocket_outlives_a_discarded_tab)
{
    Test::HeadlessTestEnvironment environment { "TestDiscardWebSocket"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    QueuedWebSocket page(WebView::Application::default_session());
    WebView::RequestServerManager::the().retire_without_delay_once_disconnected(page.client_id());
    page.disconnect();
    page.expect_waiting();
    page.expect_delivery_and_retirement();

    auto& manager = WebView::RequestServerManager::the();
    auto& session = WebView::Application::default_session();
    auto idle = TRY_OR_FAIL(manager.instance_for_site(session, "http://b.example"_utf16));
    {
        auto client = TRY_OR_FAIL(manager.connect_new_client(*idle, session, RequestServer::SiteBinding::Bound));
        manager.retire_without_delay_once_disconnected(client.client_id);
    }
    EXPECT(Test::spin_until([&] { return idle->is_retired(); }));
}

TEST_CASE(queued_websocket_outlives_a_zero_idle_timeout)
{
    Test::HeadlessTestEnvironment environment { "TestIdleWebSocket"sv };
    auto app = TRY_OR_FAIL(environment.create_application<ZeroIdleTimeoutApplication>());
    QueuedWebSocket page(WebView::Application::default_session());
    QueuedWebSocket other(WebView::Application::default_session());
    page.disconnect();
    other.disconnect();
    page.expect_waiting();
    page.expect_delivery();
    other.expect_waiting();
    other.expect_delivery_and_retirement();
}

static void expect_retirement_after_clear_and_websocket(QueuedWebSocket& page, Core::Promise<Empty>& clearing, bool websocket_ends_first)
{
    if (websocket_ends_first)
        page.instance->control_client().on_detached_websockets_changed(false);
    EXPECT(Test::spin_until([&] { return clearing.is_resolved() || clearing.is_rejected(); }));
    EXPECT(clearing.is_resolved());
    if (websocket_ends_first) {
        EXPECT(Test::spin_until([&] { return !page.instance; }));
    } else {
        page.expect_waiting();
        page.expect_delivery_and_retirement();
    }
}

TEST_CASE(queued_websocket_and_cache_clear_both_outlive_the_idle_timeout)
{
    Test::HeadlessTestEnvironment environment { "TestCacheClearWebSocket"sv };
    auto app = TRY_OR_FAIL(environment.create_application<ZeroIdleTimeoutApplication>());
    for (auto clear_starts_first : { true, false }) {
        for (auto websocket_ends_first : { false, true }) {
            QueuedWebSocket page(WebView::Application::default_session());
            page.disconnect();
            if (!clear_starts_first)
                page.expect_waiting();
            VERIFY(page.instance);
            auto clearing = WebView::RequestServerManager::the().clear_cache(UnixDateTime::earliest(), {});
            expect_retirement_after_clear_and_websocket(page, *clearing, websocket_ends_first);
        }
    }
}

TEST_CASE(queued_websocket_and_cache_clear_both_delay_capacity_eviction)
{
    Test::HeadlessTestEnvironment environment { "TestEvictionCacheClear"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>({ { "--max-site-request-servers=1"sv } }));
    auto& manager = WebView::RequestServerManager::the();
    auto& session = WebView::Application::default_session();
    for (auto clear_starts_first : { true, false }) {
        for (auto websocket_ends_first : { false, true }) {
            QueuedWebSocket page(session);
            page.disconnect();
            auto request_eviction = [&] { EXPECT(!MUST(manager.instance_for_site(session, "http://b.example"_utf16))->site().has_value()); };
            if (!clear_starts_first)
                request_eviction();
            auto clearing = manager.clear_cache(UnixDateTime::earliest(), {});
            if (clear_starts_first)
                request_eviction();
            expect_retirement_after_clear_and_websocket(page, *clearing, websocket_ends_first);
        }
    }
}

TEST_CASE(queued_websocket_delays_capacity_eviction)
{
    Test::HeadlessTestEnvironment environment { "TestEvictionWebSocket"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>({ { "--max-site-request-servers=1"sv } }));
    auto& manager = WebView::RequestServerManager::the();
    auto& session = WebView::Application::default_session();
    QueuedWebSocket page(session);
    page.disconnect();
    auto other = TRY_OR_FAIL(manager.instance_for_site(session, "http://b.example"_utf16));
    EXPECT(!other->site().has_value());
    page.expect_waiting();
    page.expect_delivery_and_retirement();
    auto next = TRY_OR_FAIL(manager.instance_for_site(session, "http://c.example"_utf16));
    EXPECT(next->site() == "http://c.example"_utf16);
    auto replacement = TRY_OR_FAIL(manager.instance_for_site(session, "http://d.example"_utf16));
    EXPECT(next->is_retired());
    EXPECT(replacement->site() == "http://d.example"_utf16);
}

TEST_CASE(clearing_the_cache_of_one_site_delays_capacity_eviction)
{
    Test::HeadlessTestEnvironment environment { "TestSiteCacheClear"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>({ { "--max-site-request-servers=1"sv } }));
    auto& manager = WebView::RequestServerManager::the();
    auto& session = WebView::Application::default_session();
    auto site = "http://a.example"_utf16;

    WeakPtr<WebView::RequestServerInstance> instance = TRY_OR_FAIL(manager.instance_for_site(session, site));
    manager.clear_cache_of_site(site);
    EXPECT(!TRY_OR_FAIL(manager.instance_for_site(session, "http://b.example"_utf16))->site().has_value());
    EXPECT(instance);
    EXPECT(Test::spin_until([&] { return !instance; }));
}

TEST_CASE(download_that_outlives_its_client_delays_retirement)
{
    Test::HeadlessTestEnvironment environment { "TestDownloadRetirement"sv };
    auto app = TRY_OR_FAIL(environment.create_application<ZeroIdleTimeoutApplication>());
    auto& manager = WebView::RequestServerManager::the();
    auto& session = WebView::Application::default_session();
    auto site = "http://a.example"_utf16;
    Test::PageServer server([](StringView) -> Test::PageResponse { return { .body = "download"sv, .hold_last_byte = true }; });

    for (auto stops : { false, true }) {
        WeakPtr<WebView::RequestServerInstance> instance = TRY_OR_FAIL(manager.instance_for_site(session, site));
        Vector<RequestServer::SiteGrant> grants { { .top_level_site = site, .frame_site = site, .may_be_without_cross_site_ancestor = true, .may_be_same_site = true } };
        auto connection = TRY_OR_FAIL(manager.connect_new_client(*instance, session, RequestServer::SiteBinding::Bound, site, grants));
        auto client = TRY_OR_FAIL(connection.end.connect<Requests::RequestClient>(connection.client_id));

        HTTP::NetworkIsolationKey key { .top_level_site = site, .frame_site = site };
        auto page_request = client->start_request("GET"sv, server.url("127.0.0.1"sv, "/"sv), {}, {}, {}, HTTP::CacheMode::NoStore, HTTP::Cookie::IncludeCredentials::No, Requests::RequestClient::TransferLease::Yes, {}, Requests::RequestClient::CacheMissNotification::No, 0, key);
        VERIFY(page_request);
        page_request->set_body_delivery_paused(true);
        bool received_headers = false;
        page_request->set_unbuffered_request_callbacks([&](auto, auto, auto const&, auto) { received_headers = true; }, [](auto) { }, [](auto) { }, [](auto, auto const&, auto) { });
        VERIFY(Test::spin_until([&] { return received_headers; }));

        auto download = instance->ui_client().adopt_request(connection.client_id, page_request->id(), Requests::RequestClient::TransferLease::No, connection.client_id);
        VERIFY(download);
        bool finished = false;
        download->set_buffered_request_finished_callback([&](auto, auto const&, auto const& error, auto, auto, auto, auto, auto payload) {
            EXPECT(!error.has_value());
            EXPECT_EQ(StringView { payload.bytes() }, "download"sv);
            finished = true;
        });

        // Reports the last client gone before the end of the download, as when the control connection is read first.
        instance->control_client().on_client_disconnected(connection.client_id);
        EXPECT(!Test::spin_until([&] { return !instance; }, AK::Duration::from_milliseconds(100)));

        if (stops)
            download->stop();
        else
            server.send_held_responses();
        EXPECT(Test::spin_until([&] { return !instance; }));
        EXPECT(Test::spin_until([&] { return finished; }, AK::Duration::from_milliseconds(stops ? 0 : 5000)) != stops);
    }
}

TEST_CASE(queued_websocket_does_not_delay_private_session_teardown)
{
    Test::HeadlessTestEnvironment environment { "TestPrivateWebSocket"sv };
    auto app = TRY_OR_FAIL(environment.create_application<ZeroIdleTimeoutApplication>());
    RefPtr<WebView::BrowsingSession> session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
    QueuedWebSocket page(*session);
    page.disconnect();
    page.expect_waiting();
    session = nullptr;
    EXPECT(!WebView::Application::private_session_if_open());
    EXPECT(!page.instance);
}

TEST_CASE(queued_websocket_does_not_keep_a_crashed_server)
{
    Test::HeadlessTestEnvironment environment { "TestLostWebSocket"sv };
    auto app = TRY_OR_FAIL(environment.create_application<ZeroIdleTimeoutApplication>());
    QueuedWebSocket page(WebView::Application::default_session());
    page.disconnect();
    page.expect_waiting();
    if (page.instance)
        page.instance->control_client().shutdown();
    EXPECT(Test::spin_until([&] { return !page.instance; }));
}

TEST_CASE(a_page_of_an_extension_in_a_frame_of_another_site_gets_no_client_for_its_hosts)
{
    Test::HeadlessTestEnvironment environment { "TestFramedExtensionPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto extension = TRY_OR_FAIL(load_test_extension(*app, environment.directory(), "\"*://*/*\""sv));
    TRY_OR_FAIL(app->extension_registry().change_granted_permissions(*extension, R"({"permissions":[],"origins":["*://*/*"]})"sv, true));
    auto frame_url = extension->base_url().complete_url("page.html"sv).release_value();
    auto body = ByteString::formatted("<!DOCTYPE html><iframe src=\"{}\" onload=\"document.title = 'loaded'\"></iframe>", frame_url);

    Test::PageServer server { [&](StringView) -> Test::PageResponse { return { .body = body }; } };
    auto view = Test::create_view();
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return view->title() == "loaded"sv; }));

    size_t processes_of_extension = 0;
    WebView::WebContentClient::for_each_client([&](WebView::WebContentClient& client) {
        auto& bindings = client.request_server_site_bindings();
        if (!bindings.client_id().has_value() || WebView::ExtensionWebRequests::extension_of_client(*bindings.client_id()).ptr() != extension.ptr())
            return IterationDecision::Continue;
        ++processes_of_extension;
        EXPECT(!WebView::ExtensionWebRequests::connect_for_host_permission(bindings, URL::Parser::basic_parse("https://a.example/"sv).release_value()).has_value());
        return IterationDecision::Continue;
    });
    EXPECT_EQ(processes_of_extension, 1u);
}

TEST_CASE(a_request_of_the_browser_itself_has_the_cookies_of_the_site_it_is_for)
{
    Test::HeadlessTestEnvironment environment { "TestBrowserRequestCookies"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    ByteString request_head;
    Test::PageServer server([&](StringView, StringView head) -> Test::PageResponse {
        request_head = head;
        return {};
    });
    auto url = server.url("127.0.0.1"sv, "/"sv);
    auto same_site = HTTP::Cookie::SameSiteContext::same_site();
    WebView::Application::default_session().cookie_jar->set_cookie(url, *HTTP::Cookie::parse_cookie(url, "name=value; HttpOnly; SameSite=Strict"sv), HTTP::Cookie::Source::Http, {}, same_site);

    for (auto include_credentials : { HTTP::Cookie::IncludeCredentials::Yes, HTTP::Cookie::IncludeCredentials::No }) {
        WebView::UIRequestSession session { WebView::IsPrivate::No };
        auto request = session.start_request("GET"sv, url, HTTP::HeaderList::create(), {}, HTTP::CacheMode::NoStore, include_credentials);
        VERIFY(request);
        bool finished = false;
        request->set_buffered_request_finished_callback([&](auto, auto const&, auto const& error, auto const&...) {
            EXPECT(!error.has_value());
            finished = true;
        });
        Core::EventLoop::current().spin_until([&] { return finished; });
        EXPECT_EQ(request_head.contains("name=value"sv), include_credentials == HTTP::Cookie::IncludeCredentials::Yes);
    }
}

TEST_CASE(only_the_visited_site_sets_an_hsts_policy)
{
    Test::HeadlessTestEnvironment environment { "TestFirstPartyHSTS"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& manager = WebView::Application::request_server_manager();
    auto& session = WebView::Application::default_session();
    auto& hsts_store = *session.hsts_store;

    auto http_site = "http://visited.example"_utf16;
    auto client = MUST(WebView::PartitionedRequestServerClient::connect(session, WebView::NavigationRequestSites { .top_level_site = http_site, .frame_site = http_site }, {}));
    auto instance = MUST(manager.instance_for_site(session, http_site));
    auto browser_instance = MUST(manager.browser_instance(session));

    auto respond = [&](WebView::RequestServerInstance& instance, int client_id, StringView host, Optional<HTTP::Cookie::PartitionContext> context) {
        auto url = URL::Parser::basic_parse(ByteString::formatted("https://{}/", host)).release_value();
        HTTP::HSTS::ParsedHSTSPolicy policy { .max_age = AK::Duration::from_seconds(1000), .include_sub_domains = false };
        instance.control_client().on_store_response_cookies_and_hsts_policy(client_id, url, context, HTTP::Cookie::SameSiteContext::same_site(), {}, policy);
        return hsts_store.is_known_hsts_host(MUST(String::from_utf8(host)));
    };
    HTTP::Cookie::PartitionContext visited { .top_level_site = http_site };
    HTTP::Cookie::PartitionContext other { .top_level_site = "https://other.example"_utf16 };

    EXPECT(respond(*instance, client->client_id(), "visited.example"sv, visited));
    EXPECT(respond(*instance, client->client_id(), "static.visited.example"sv, visited));
    EXPECT(!respond(*instance, client->client_id(), "third-party.example"sv, visited));
    EXPECT(!respond(*instance, client->client_id(), "other.example"sv, other));

    auto browser_client_id = browser_instance->ui_client().request_server_client_id();
    EXPECT(!respond(*browser_instance, browser_client_id, "other.example"sv, {}));
    EXPECT(!respond(*browser_instance, browser_client_id, "other.example"sv, other));
}

TEST_CASE(a_request_server_reports_the_network_use_of_its_own_clients_alone)
{
    Test::HeadlessTestEnvironment environment { "TestRequestServerNetworkUse"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& monitor = WebView::TabPerformanceMonitor::the();
    auto& manager = WebView::Application::request_server_manager();
    auto& session = WebView::Application::default_session();
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string()));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });

    auto site = "https://a.example"_utf16;
    auto client = MUST(WebView::PartitionedRequestServerClient::connect(session, WebView::NavigationRequestSites { .top_level_site = site, .frame_site = site }, view->view_id()));
    auto instance = MUST(manager.instance_for_site(session, site));
    auto other_instance = MUST(manager.instance_for_site(session, "https://b.example"_utf16));

    Optional<WebView::TabPerformanceStats> stats;
    view->on_performance_stats = [&](auto const& new_stats) { stats = new_stats; };
    WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::ShowTabPerformanceMonitor, true);

    auto now = MonotonicTime::now();
    other_instance->control_client().on_network_usage({ { .client_id = client->client_id(), .download_bytes = 1000 } }, 500'000);
    instance->control_client().on_network_usage({ { .client_id = client->client_id(), .upload_bytes = 1000 } }, 500'000);
    monitor.sample(now);
    VERIFY(stats.has_value());
    EXPECT_EQ(stats->upload_bytes_per_second, 1000u);
    EXPECT_EQ(stats->download_bytes_per_second, 0u);
}

TEST_CASE(private_views_start_with_fresh_site_data_after_the_last_one_closes)
{
    Test::HeadlessTestEnvironment environment { "TestPrivateViewSiteData"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string()));
    size_t requests = 0;
    Test::PageServer server([&](StringView path, StringView request) -> Test::PageResponse {
        if (path == "/cached"sv) {
            ++requests;
            return { .cache_control = "max-age=3600"sv, .body = "!"sv };
        }
        if (path == "/copy"sv)
            return { .body = "<script>document.title = 'result:' + (sessionStorage.marker || 'empty')</script>"sv };
        if (path == "/write"sv)
            return { .headers = "Set-Cookie: marker=private; HttpOnly\r\n"sv, .body = "<script>localStorage.marker = 'private'; document.title = 'result:stored'</script>"sv };
        if (request.contains("marker=private"sv))
            return { .body = "<script>document.title = 'result:cookie:' + localStorage.marker</script>"sv };
        return { .body = "<script>document.title = 'result:' + (localStorage.marker || 'empty')</script>"sv };
    });
    auto visit = [&](StringView path, Optional<u64> copy_from = {}) {
        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
        if (copy_from.has_value())
            view->copy_tab_state_from(*copy_from, false);
        view->load_from_browser_ui(server.url("127.0.0.1"sv, path));
        Core::EventLoop::current().spin_until([&] { return view->title().starts_with("result:"_utf16); });
        return view;
    };
    {
        auto first = visit("/write"sv);
        EXPECT_EQ(first->title(), "result:stored"sv);
        EXPECT_EQ(visit("/read"sv)->title(), "result:cookie:private"sv);
    }
    Core::EventLoop::current().spin_until([] { return !WebView::Application::private_session_if_open(); });
    auto old_view = visit("/read"sv);
    EXPECT_EQ(old_view->title(), "result:empty"sv);
    EXPECT_EQ(visit("/write"sv)->title(), "result:stored"sv);

    // Resetting private browsing can leave the old views alive while the next session opens.
    // A clear for the new session should leave the response in the old view's cache.
    auto fetch = [](auto& view) {
        auto title = view->title();
        view->run_javascript("fetch('/cached').then(response => response.text()).then(text => document.title += text)"_string);
        EXPECT(Test::spin_until([&] { return title != view->title(); }));
    };
    fetch(old_view);
    old_view->run_javascript("sessionStorage.marker = 'previous'; document.title = 'ready'"_string);
    VERIFY(Test::spin_until([&] { return old_view->title() == "ready"sv; }));
    EXPECT_EQ(visit("/copy"sv, old_view->view_id())->title(), "result:previous"sv);
    app->reset_private_browsing_session();
    auto new_view = visit("/write"sv);
    EXPECT_EQ(visit("/copy"sv, old_view->view_id())->title(), "result:empty"sv);
    EXPECT(!new_view->copy_session_history_from(*old_view));

    fetch(new_view);
    fetch(old_view);
    fetch(new_view);
    EXPECT_EQ(requests, 2u);

    auto& manager = WebView::Application::request_server_manager();
    TRY_OR_FAIL(manager.clear_cache(UnixDateTime::earliest(), { .private_session_id = new_view->page().client().session().id() })->await());
    fetch(old_view);
    EXPECT_EQ(requests, 2u);
    fetch(new_view);
    EXPECT_EQ(requests, 3u);

    TRY_OR_FAIL(manager.clear_cache(UnixDateTime::earliest(), { .all_private_sessions = true })->await());
    fetch(old_view);
    fetch(new_view);
    EXPECT_EQ(requests, 5u);

    // The host is the same in both views. Clearing its cookie only affects the new session.
    size_t old_removals = 0;
    size_t new_removals = 0;
    old_view->listen_for_host_cookie_changes([&](auto cookies) { old_removals += cookies.size(); });
    new_view->listen_for_host_cookie_changes([&](auto cookies) { new_removals += cookies.size(); });
    auto removal = new_view->session().cookie_jar->expire_cookies_accessed_since(UnixDateTime::earliest());
    old_view->stop_listening_for_host_cookie_changes();
    new_view->stop_listening_for_host_cookie_changes();
    TRY_OR_FAIL(move(removal));
    EXPECT_EQ(old_removals, 0u);
    EXPECT_EQ(new_removals, 1u);

    // Settings clears all site data, including the previous session while its views are closing.
    auto& old_cookies = *old_view->session().cookie_jar;
    EXPECT_EQ(old_cookies.get_all_cookies().size(), 1u);
    using Delete = WebView::Application::ClearBrowsingDataOptions::Delete;
    TRY_OR_FAIL(app->clear_browsing_data({ .delete_site_data = Delete::Yes })->await());
    EXPECT(old_cookies.get_all_cookies().is_empty());
}

// RequestServer asks the UI process for the cookies of a request by the ID of the client that made it. The UI process
// uses the browsing session that it created the client for, so a client of a private session that has since been
// restarted never gets the new session's cookies.

TEST_CASE(request_server_client_sessions)
{
    Test::HeadlessTestEnvironment environment { "TestRequestServerClientSessions"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto normal_client = connect_request_server_client(WebView::Application::default_session());
    VERIFY(app->session_for_request_server_client(normal_client).ptr() == &WebView::Application::default_session());

    // The views of the first private session keep it alive after the user restarts private browsing.
    auto first_private_session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
    auto first_private_client = connect_request_server_client(*first_private_session);
    auto first_ui_private_client = ui_request_client_id(WebView::UIRequestSession(WebView::IsPrivate::Yes)).release_value();
    VERIFY(app->session_for_request_server_client(first_ui_private_client) == first_private_session);

    app->reset_private_browsing_session();
    auto second_private_session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
    auto second_private_client = connect_request_server_client(*second_private_session);

    // The UI process's own private client is replaced along with the session, so its requests use the new cookies.
    auto second_ui_private_client = ui_request_client_id(WebView::UIRequestSession(WebView::IsPrivate::Yes)).release_value();
    VERIFY(app->session_for_request_server_client(second_ui_private_client) == second_private_session);

    VERIFY(first_private_session.ptr() != second_private_session.ptr());
    VERIFY(app->session_for_request_server_client(first_private_client) == first_private_session);
    VERIFY(app->session_for_request_server_client(second_private_client) == second_private_session);

    // A client ID that was never handed out belongs to no session.
    VERIFY(!app->session_for_request_server_client(-1));

    // When RequestServer restarts, every WebContent process gets a replacement client. The one for a view of the old
    // private session must keep using that session's cookies.
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string()));
    app->reset_private_browsing_session();
    auto old_private_view = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
    auto& old_private_session = old_private_view->page().client().session();
    app->reset_private_browsing_session();
    auto new_private_view = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
    auto& new_private_session = new_private_view->page().client().session();
    VERIFY(&old_private_session != &new_private_session);

    // Pages that a private view opens are private too, whether they share its process or get their own.
    Vector<bool> popups_are_private;
    auto open_popup = move(new_private_view->on_new_web_view);
    new_private_view->on_new_web_view = [&](auto activate_tab, auto hints, WebView::CanonicalTraversable& traversable) {
        auto handle = open_popup(activate_tab, hints, traversable);
        popups_are_private.append(WebView::ViewImplementation::find_view_by_handle(handle)->is_private() == WebView::IsPrivate::Yes);
        return handle;
    };
    new_private_view->run_javascript("window.open('about:blank'); window.open('about:blank', '_blank', 'noopener');"_string);
    Core::EventLoop::current().spin_until([&] { return popups_are_private.size() == 2; });
    VERIFY(popups_are_private[0] && popups_are_private[1]);

    // Holding on to the old control client keeps its address from being reused by the replacement.
    NonnullRefPtr<Requests::RequestControlClient> old_control_client = WebView::Application::request_server_control_client();
    WebView::Application::process_manager().for_each_process([](WebView::Process& process) {
        if (process.type() == WebView::ProcessType::RequestServer)
            MUST(Core::System::kill(process.pid(), SIGKILL));
    });
    Core::EventLoop::current().spin_until([&] {
        return &WebView::Application::request_server_control_client() != old_control_client.ptr();
    });

    VERIFY(!app->request_server_client_ids_for_testing(old_private_session).is_empty());
    VERIFY(!app->request_server_client_ids_for_testing(new_private_session).is_empty());

    // RequestServer hands out a client ID only once, so the UI process forgets a client when it disconnects.
    auto disconnecting_client = connect_request_server_client(WebView::Application::default_session());
    VERIFY(app->session_for_request_server_client(disconnecting_client));
    s_clients.clear();
    Core::EventLoop::current().spin_until([&] { return !app->session_for_request_server_client(disconnecting_client); });

    // A worker uses the cookies of the browsing session of the process it runs in, also one that a page's worker
    // starts after the page's private session was restarted, whether or not the next private session has begun.
    auto worker_owner_view = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
    worker_owner_view->load_from_browser_ui(URL::Parser::basic_parse("data:text/html,<title>workers</title>"sv).release_value());
    Core::EventLoop::current().spin_until([&] { return worker_owner_view->title() == "workers"sv; });
    auto& worker_owner_session = worker_owner_view->page().client().session();
    worker_owner_view->run_javascript(R"js(
        const script = `
            const nestedWorkers = [];
            onmessage = () => {
                const nestedWorker = new Worker("data:text/javascript,postMessage(0)");
                nestedWorker.onmessage = () => postMessage(nestedWorkers.length);
                nestedWorkers.push(nestedWorker);
            };
            postMessage(0);
        `;
        window.worker = new Worker(`data:text/javascript,${encodeURIComponent(script)}`);
        worker.onmessage = event => document.title = `nested workers: ${event.data}`;
    )js"_string);
    auto wait_for_nested_workers = [&](size_t count) {
        auto title = ByteString::formatted("nested workers: {}", count);
        Core::EventLoop::current().spin_until([&] { return worker_owner_view->title() == title.view(); });
    };
    wait_for_nested_workers(0);

    app->reset_private_browsing_session();
    worker_owner_view->run_javascript("worker.postMessage(null);"_string);
    wait_for_nested_workers(1);
    auto next_private_view = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
    VERIFY(&next_private_view->page().client().session() != &worker_owner_session);
    worker_owner_view->run_javascript("worker.postMessage(null);"_string);
    wait_for_nested_workers(2);

    size_t worker_count = 0;
    WebView::WorkerAgentManager::the().for_each_request_server_site_bindings([&](WebView::RequestServerSiteBindings& bindings) {
        VERIFY(app->session_for_request_server_client(*bindings.client_id()).ptr() == &worker_owner_session);
        ++worker_count;
        return IterationDecision::Continue;
    });
    VERIFY(worker_count == 3);
    outln("PASS: RequestServer clients use the cookies of the browsing session they were created for");
}

TEST_CASE(request_server_clients_look_up_known_hsts_hosts_of_their_session)
{
    Test::HeadlessTestEnvironment environment { "TestRequestServerKnownHSTSHosts"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto& normal_session = WebView::Application::default_session();
    auto private_session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
    normal_session.hsts_store->store_policy("normal.test"_string, { AK::Duration::from_seconds(3600), false });
    private_session->hsts_store->store_policy("private.test"_string, { AK::Duration::from_seconds(3600), false });

    auto connect_client = [](WebView::BrowsingSession& session) {
        auto connection = MUST(WebView::connect_new_request_server_client(session, RequestServer::SiteBinding::Bound));
        return MUST(connection.end.connect<Requests::RequestClient>(connection.client_id));
    };
    auto look_up = [](Requests::RequestClient& client, String const& host) {
        Optional<bool> answer;
        client.look_up_known_hsts_host(host, [&](bool is_known) { answer = is_known; });
        Core::EventLoop::current().spin_until([&] { return answer.has_value(); });
        return *answer;
    };

    auto normal_client = connect_client(normal_session);
    auto private_client = connect_client(*private_session);
    EXPECT(look_up(*normal_client, "normal.test"_string));
    EXPECT(look_up(*normal_client, "anything.dev."_string));
    EXPECT(!look_up(*normal_client, "private.test"_string));
    EXPECT(look_up(*private_client, "private.test"_string));
    EXPECT(!look_up(*private_client, "normal.test"_string));

    auto& manager = WebView::Application::request_server_manager();
    auto normal_instance = TRY_OR_FAIL(manager.browser_instance(normal_session));
    auto& on_look_up = normal_instance->control_client().on_look_up_known_hsts_host;
    EXPECT(!on_look_up(client_id_of(*normal_client), "unknown.test"_string));
    EXPECT(on_look_up(client_id_of(*private_client), "unknown.test"_string));
}
