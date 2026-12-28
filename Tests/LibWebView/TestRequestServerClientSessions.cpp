/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibGfx/SystemTheme.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/RequestControlClient.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CookieJar.h>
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
#include <LibWebView/Utilities.h>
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

// Connects a new RequestServer client the way the UI process does for its helpers, and asks RequestServer which ID
// it gave the client. The clients stay connected until the test ends, as RequestServer reuses the IDs of closed ones.
Vector<NonnullRefPtr<Requests::RequestClient>> s_clients;

int client_id_of(Requests::RequestClient& client)
{
    return client.send_sync<Messages::RequestServer::GetClientId>()->client_id();
}

int connect_request_server_client(WebView::BrowsingSession& session)
{
    auto connection = MUST(WebView::connect_new_request_server_client(session, RequestServer::SiteBinding::Bound));
    auto client = make_ref_counted<Requests::RequestClient>(MUST(connection.handle.create_transport()));
    auto client_id = client->send_sync<Messages::RequestServer::GetClientId>()->client_id();
    s_clients.append(move(client));
    return client_id;
}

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
        auto url = URL::Parser::basic_parse(input).release_value();
        WebView::Application::default_session().apply_hsts(url);
        EXPECT_EQ(url.serialize(), expected);
    };
    check("http://anything.dev./"sv, "https://anything.dev./"sv);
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
    (void)WebView::TabPerformanceMonitor::the();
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

    other_instance->control_client().on_network_usage({ { .client_id = client->client_id(), .download_bytes = 1000 } }, 500'000);
    instance->control_client().on_network_usage({ { .client_id = client->client_id(), .upload_bytes = 1000 } }, 500'000);
    Core::EventLoop::current().spin_until([&] { return stats.has_value() && stats->upload_bytes_per_second != 0; });
    EXPECT_EQ(stats->download_bytes_per_second, 0u);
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
    auto first_ui_private_client = client_id_of(*TRY_OR_FAIL(WebView::Application::request_server_client(WebView::IsPrivate::Yes)));
    VERIFY(app->session_for_request_server_client(first_ui_private_client) == first_private_session);

    app->reset_private_browsing_session();
    auto second_private_session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
    auto second_private_client = connect_request_server_client(*second_private_session);

    // The UI process's own private client is replaced along with the session, so its requests use the new cookies.
    auto second_ui_private_client = client_id_of(*TRY_OR_FAIL(WebView::Application::request_server_client(WebView::IsPrivate::Yes)));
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
        return make_ref_counted<Requests::RequestClient>(MUST(connection.handle.create_transport()));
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
