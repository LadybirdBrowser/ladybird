/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/IPv4Address.h>
#include <AK/LexicalPath.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Socket.h>
#include <LibCore/TCPServer.h>
#include <LibCore/Timer.h>
#include <LibDatabase/Database.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/ServiceWorkerStore.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebWorkerClient.h>
#include <LibWebView/WorkerAgentManager.h>

using WebView::ServiceWorkerStore;
using namespace Web::ServiceWorker;

static URL::URL url(StringView string)
{
    return URL::Parser::basic_parse(string).release_value();
}

static void store_registration(ServiceWorkerStore& store, u64 id, StringView scope, UnixDateTime last_write)
{
    Vector<ServiceWorkerScriptResource> script_resources;
    script_resources.append({
        .url = url("https://example.com/worker.js"sv),
        .response_url = {},
        .status = 200,
        .header_list = { { "Content-Type"sv, "text/javascript"sv } },
        .body = MUST(ByteBuffer::copy("// A worker."sv.bytes())),
    });
    ServiceWorkerStore::Registration registration {
        .id = id,
        .storage_key_origin = url("https://example.com"sv).origin(),
        .top_level_site = "https://example.com"_utf16,
        .has_cross_site_ancestor = false,
        .scope_url = url(scope),
        .update_via_cache = ServiceWorkerUpdateViaCache::Imports,
        .navigation_preload_enabled = false,
        .navigation_preload_header_value = "true"sv,
        .last_update_check_time = {},
        .last_write = last_write,
        .waiting_worker = {},
        .active_worker = ServiceWorkerStore::Worker {
            .id = id,
            .script_url = url("https://example.com/worker.js"sv),
            .type = Web::HTML::WorkerType::Classic,
            .state = ServiceWorkerState::Activated,
            .set_of_event_types_to_handle = {},
            .top_level_origin = url("https://example.com"sv).origin(),
        },
    };
    Array new_script_resources { ServiceWorkerStore::NewScriptResources { .worker_id = id, .script_resources = script_resources } };
    MUST(store.put_registration(registration, new_script_resources));
}

static Vector<String> stored_scopes(ServiceWorkerStore& store)
{
    Vector<String> scopes;
    for (auto const& registration : MUST(store.load_registrations()).registrations)
        scopes.append(registration.scope_url.serialize());
    return scopes;
}

TEST_CASE(clearing_site_data_clears_the_registrations_that_changed_since_a_time)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerRegistryStore"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(ServiceWorkerStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto owned_store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));
    auto& store = *owned_store;
    store_registration(store, 1, "https://example.com/old/"sv, UnixDateTime::from_milliseconds_since_epoch(1000));
    store_registration(store, 2, "https://example.com/new/"sv, UnixDateTime::from_milliseconds_since_epoch(5000));
    store_registration(store, 3, "https://example.com/newest/"sv, UnixDateTime::from_milliseconds_since_epoch(9000));

    auto& session = WebView::Application::default_session();
    session.service_worker_store = move(owned_store);
    session.service_worker_registry->load_stored_registrations();
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);

    session.service_worker_registry->clear_site_data_since(UnixDateTime::from_milliseconds_since_epoch(5000));
    EXPECT_EQ(stored_scopes(store), Vector { "https://example.com/old/"_string });
    EXPECT_EQ(TRY_OR_FAIL(store.load_script_resources(1)).size(), 1u);
    EXPECT_EQ(TRY_OR_FAIL(store.load_script_resources(2)).size(), 0u);
    EXPECT_EQ(TRY_OR_FAIL(store.load_script_resources(3)).size(), 0u);

    // A registration that is no longer in memory is not written again.
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(stored_scopes(store), Vector { "https://example.com/old/"_string });

    session.service_worker_registry->clear_site_data_since(UnixDateTime::from_milliseconds_since_epoch(0));
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT(stored_scopes(store).is_empty());
}

namespace {

constexpr auto registering_page = R"html(<!DOCTYPE html><script>
navigator.serviceWorker.onmessage = event => {
    document.title = event.data;
};
navigator.serviceWorker.register("/worker.js");
navigator.serviceWorker.ready.then(() => {
    document.title = "ready";
});
function claim() {
    navigator.serviceWorker.ready.then(registration => registration.active.postMessage("claim"));
}
</script>)html"sv;

constexpr auto plain_page = R"html(<!DOCTYPE html><script>
window.marker = 0;
let looks = 0;
setInterval(() => {
    document.title = `${navigator.serviceWorker.controller ? "controlled" : "uncontrolled"} ${window.marker} ${++looks}`;
}, 5);
</script>)html"sv;

// The page shows the states of the worker that its update installs.
constexpr auto updating_page = R"html(<!DOCTYPE html><script>
const registered = navigator.serviceWorker.register("/worker-of-versions.js");
navigator.serviceWorker.ready.then(() => {
    document.title = "ready";
});
function show_states_of(worker) {
    worker.onstatechange = () => {
        document.title = worker.state;
    };
}
async function update() {
    const registration = await registered;
    registration.onupdatefound = () => show_states_of(registration.installing);
    await registration.update();
}
async function unregister() {
    const registration = await registered;
    await registration.unregister();
    document.title = "unregistered";
}
</script>)html"sv;

// The page's DOMContentLoaded event waits for a script that never arrives, and so does the job it schedules.
constexpr auto page_registering_before_dom_content_loaded = R"html(<!DOCTYPE html><script>
navigator.serviceWorker.register("/worker.js");
document.title = "scheduled";
</script><script src="/never.js"></script>)html"sv;

constexpr auto page_registering_a_script_that_never_arrives = R"html(<!DOCTYPE html><script>
navigator.serviceWorker.register("/never-worker.js");
</script>)html"sv;

constexpr auto worker_script = R"js(
self.addEventListener("message", async event => {
    await clients.claim();
    event.source.postMessage("claimed");
});
)js"sv;

class PageServer {
public:
    PageServer()
    {
        m_server = MUST(Core::TCPServer::try_create());
        MUST(m_server->listen(IPv4Address { 127, 0, 0, 1 }, 0));
        m_server->on_ready_to_accept = [this] {
            auto socket = MUST(m_server->accept());
            MUST(socket->set_blocking(false));
            m_connections.append(make<Connection>(move(socket)));
            auto& connection = *m_connections.last();
            connection.socket->on_ready_to_read = [this, &connection] { read_from(connection); };
        };
    }

    URL::URL url(StringView path) const
    {
        return URL::Parser::basic_parse(ByteString::formatted("http://127.0.0.1:{}{}", *m_server->local_port(), path)).release_value();
    }

    Vector<ByteString> const& requests() const { return m_requests; }

private:
    struct Connection {
        AK_ALLOC_WITH_KMALLOC;

        NonnullOwnPtr<Core::TCPSocket> socket;
        ByteBuffer data {};
    };

    void read_from(Connection& connection)
    {
        auto buffer = MUST(ByteBuffer::create_uninitialized(16 * KiB));
        auto received = connection.socket->read_some(buffer);
        if (received.is_error() || received.value().is_empty()) {
            connection.socket->on_ready_to_read = nullptr;
            return;
        }
        connection.data.append(received.value());

        auto data = StringView { connection.data.bytes() };
        if (!data.contains("\r\n\r\n"sv))
            return;

        m_requests.append(ByteString { data.split_view("\r\n\r\n"sv)[0] });
        auto path = data.split_view("\r\n"sv)[0].split_view(' ')[1];
        if (path.starts_with("/never"sv)) {
            connection.socket->on_ready_to_read = nullptr;
            return;
        }
        auto is_script = path.starts_with("/worker"sv);
        auto body = registering_page;
        auto extra_headers = ""sv;
        ByteString versioned_script;
        if (path.starts_with("/worker-of-versions"sv)) {
            // Only the first update finds a changed script.
            versioned_script = ByteString::formatted("// Version {}", min(++m_versions_served, 2uz));
            body = versioned_script;
        } else if (is_script) {
            body = worker_script;
        } else if (path.starts_with("/updating"sv)) {
            body = updating_page;
        } else if (path.starts_with("/plain"sv)) {
            body = plain_page;
        } else if (path.starts_with("/blocked"sv)) {
            body = page_registering_before_dom_content_loaded;
        } else if (path.starts_with("/fetching"sv)) {
            body = page_registering_a_script_that_never_arrives;
        } else if (path.starts_with("/strict-cookie"sv)) {
            body = plain_page;
            extra_headers = "Set-Cookie: strict=1; SameSite=Strict\r\n"sv;
        }
        auto response = ByteString::formatted("HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n{}\r\n{}",
            is_script ? "text/javascript"sv : "text/html"sv, body.length(), extra_headers, body);
        MUST(connection.socket->write_until_depleted(response.bytes()));
        connection.socket->on_ready_to_read = nullptr;
        connection.data.clear();
    }

    RefPtr<Core::TCPServer> m_server;
    Vector<NonnullOwnPtr<Connection>> m_connections;
    Vector<ByteString> m_requests;
    size_t m_versions_served { 0 };
};

struct PlainPageState {
    bool is_controlled { false };
    size_t marker { 0 };
    size_t looks { 0 };
};

class Browser {
public:
    using Tab = NonnullOwnPtr<WebView::HeadlessWebView>;

    Browser()
        : m_theme(MUST(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string())))
    {
    }

    Tab open_registering_page()
    {
        auto tab = open("/page"sv);
        Core::EventLoop::current().spin_until([&] { return tab->title() == "ready"sv; });
        return tab;
    }

    Tab open_plain_page()
    {
        auto tab = open("/plain"sv);
        (void)state_of(*tab);
        return tab;
    }

    Tab open_updating_page()
    {
        auto tab = open("/updating"sv);
        Core::EventLoop::current().spin_until([&] { return tab->title() == "ready"sv; });
        return tab;
    }

    Tab open_page_setting_a_strict_cookie()
    {
        auto tab = open("/strict-cookie"sv);
        (void)state_of(*tab);
        return tab;
    }

    URL::URL url(StringView path) const { return m_server.url(path); }

    ByteString request_for(StringView path) const
    {
        auto request_line = ByteString::formatted("GET {} ", path);
        Optional<ByteString> found;
        Core::EventLoop::current().spin_until([&] {
            if (auto request = m_server.requests().first_matching([&](auto const& candidate) { return candidate.starts_with(request_line); }); request.has_value())
                found = *request;
            return found.has_value();
        });
        return found.release_value();
    }

    Tab open_page_registering_before_dom_content_loaded()
    {
        auto tab = open("/blocked"sv);
        Core::EventLoop::current().spin_until([&] { return tab->title() == "scheduled"sv; });
        return tab;
    }

    // Returns once the job's script is being fetched.
    Tab open_page_registering_a_script_that_never_arrives()
    {
        auto tab = open("/fetching"sv);
        (void)request_for("/never-worker.js"sv);
        return tab;
    }

    void close(Tab tab)
    {
        bool closed = false;
        tab->on_close = [&] { closed = true; };
        tab->request_close();
        Core::EventLoop::current().spin_until([&] { return closed; });
    }

    static PlainPageState state_of(WebView::HeadlessWebView const& tab)
    {
        Optional<PlainPageState> state;
        Core::EventLoop::current().spin_until([&] {
            auto parts = tab.title().to_byte_string().split(' ');
            if (parts.size() != 3)
                return false;
            state = PlainPageState { parts[0] == "controlled"sv, parts[1].to_number<size_t>().value(), parts[2].to_number<size_t>().value() };
            return true;
        });
        return state.release_value();
    }

    static bool is_controlled_after_what_was_sent_before(WebView::HeadlessWebView& tab)
    {
        auto marker = state_of(tab).marker + 1;
        tab.run_javascript(MUST(String::formatted("window.marker = {};", marker)));
        Core::EventLoop::current().spin_until([&] { return state_of(tab).marker == marker; });
        auto looks = state_of(tab).looks;
        Core::EventLoop::current().spin_until([&] { return state_of(tab).looks > looks + 1; });
        return state_of(tab).is_controlled;
    }

    static void wait(AK::Duration duration)
    {
        bool waited = false;
        auto timer = Core::Timer::create_single_shot(duration, [&] { waited = true; });
        timer->start();
        Core::EventLoop::current().spin_until([&] { return waited; });
    }

    static Optional<Web::HTML::WorkerAgentId> running_service_worker(WebView::BrowsingSession const& session)
    {
        Optional<Web::HTML::WorkerAgentId> agent_id;
        WebView::WorkerAgentManager::the().for_each_agent_environment([&](WebView::WebWorkerClient& client, auto const&, WebView::BrowsingSession const* client_session, Web::HTML::AgentType agent_type) {
            if (agent_type == Web::HTML::AgentType::ServiceWorker && client_session == &session)
                agent_id = client.agent_id();
        });
        return agent_id;
    }

private:
    Tab open(StringView path)
    {
        auto tab = WebView::HeadlessWebView::create(m_theme, { 800, 600 }, WebView::IsPrivate::Yes);
        tab->load_from_browser_ui(m_server.url(path));
        return tab;
    }

    Core::AnonymousBuffer m_theme;
    PageServer m_server;
};

}

static void worker_of_a_restarted_private_session_claims_only_clients_of_its_session(Browser& browser)
{
    auto registering_tab = browser.open_registering_page();
    auto tab_of_the_same_session = browser.open_plain_page();
    WebView::Application::the().reset_private_browsing_session();
    auto tab_of_the_next_session = browser.open_plain_page();
    EXPECT_EQ(&registering_tab->page().client().session(), &tab_of_the_same_session->page().client().session());
    EXPECT_NE(&registering_tab->page().client().session(), &tab_of_the_next_session->page().client().session());

    registering_tab->run_javascript("claim();"_string);
    Core::EventLoop::current().spin_until([&] { return registering_tab->title() == "claimed"sv; });

    EXPECT(Browser::is_controlled_after_what_was_sent_before(*tab_of_the_same_session));
    EXPECT(!Browser::is_controlled_after_what_was_sent_before(*tab_of_the_next_session));

    browser.close(move(registering_tab));
    browser.close(move(tab_of_the_same_session));
    browser.close(move(tab_of_the_next_session));
}

TEST_CASE(service_worker_sessions)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerSessions"sv, 120 };
    auto app = TRY_OR_FAIL(environment.create_application());
    Browser browser;

    worker_of_a_restarted_private_session_claims_only_clients_of_its_session(browser);
}

// The Hub fetches a job's script with the referrer and the site for cookies that its own records give the client,
// whatever the client's process claims: here, another document URL and an opaque site for cookies.
TEST_CASE(service_worker_script_fetch_ignores_claims_of_its_client)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerScriptFetchClient"sv, 120 };
    auto app = TRY_OR_FAIL(environment.create_application());
    Browser browser;

    auto tab = browser.open_page_setting_a_strict_cookie();
    auto const& document = tab->traversable().active_document();
    auto const& settings = document.relevant_global_object().relevant_settings_object();
    auto claimed_url = browser.url("/claimed"sv);
    Web::HTML::SerializedEnvironmentSettingsObject claimed_client {
        .id = settings.id(),
        .environment = { .creation_url = claimed_url, .top_level_creation_url = claimed_url, .top_level_origin = document.origin() },
        .api_base_url = claimed_url,
        .origin = document.origin(),
        .has_cross_site_ancestor = false,
        .is_part_of_the_browser = false,
        .policy_container = {},
        .cross_origin_isolated_capability = Web::HTML::CanUseCrossOriginIsolatedAPIs::No,
        .prohibits_mixed_security_contexts = Web::MixedContent::ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts,
        .agent_cluster_id = {},
        .agent_cluster_cross_origin_isolation_mode = Web::HTML::CrossOriginIsolationMode::None,
        .time_origin = 0,
        .global = Web::HTML::SerializedWindow {
            .associated_document = { .url = claimed_url, .site_for_cookies = URL::Origin::create_opaque(), .relevant_settings_object_is_secure_context = false, .relevant_settings_object_policy_container = {} },
            .navigable_is_top_level = false,
        },
    };
    ServiceWorkerJobRequest request {
        .request_id = 1,
        .job_type = ServiceWorkerJobType::Register,
        .client = move(claimed_client),
        .scope_url = browser.url("/"sv),
        .script_url = browser.url("/worker-of-claims.js"sv),
        .worker_type = Web::HTML::WorkerType::Classic,
        .update_via_cache = ServiceWorkerUpdateViaCache::Imports,
        .client_has_dispatched_dom_content_loaded = true,
        .registration_id = {},
    };
    auto& stub = static_cast<WebContentClientStub&>(tab->page().client());
    stub.did_schedule_service_worker_job(tab->page().id(), move(request));

    auto script_request = browser.request_for("/worker-of-claims.js"sv);
    EXPECT(script_request.contains(ByteString::formatted("Referer: {}", browser.url("/strict-cookie"sv))));
    EXPECT(script_request.contains("strict=1"sv));

    browser.close(move(tab));
}

// A running worker that has no pending events stops once no client of its partition remains, and not before.
TEST_CASE(service_worker_idle_stop)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerIdleStop"sv, 120 };
    auto app = TRY_OR_FAIL(environment.create_application());
    Browser browser;

    auto registering_tab = browser.open_registering_page();
    auto other_tab = browser.open_plain_page();
    auto& session = registering_tab->page().client().session();
    browser.close(move(registering_tab));
    Browser::wait(AK::Duration::from_seconds(1));
    EXPECT(Browser::running_service_worker(session).has_value());

    browser.close(move(other_tab));
    Core::EventLoop::current().spin_until([&] { return !Browser::running_service_worker(session).has_value(); });
}

// The documents of a lost process are not service worker clients.
TEST_CASE(service_worker_clients_of_a_lost_process)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerClientsOfALostProcess"sv, 120 };
    auto app = TRY_OR_FAIL(environment.create_application());
    Browser browser;

    // A job that waited for the DOMContentLoaded event of its lost client holds up no other job of its scope.
    auto lost_tab = browser.open_page_registering_before_dom_content_loaded();
    lost_tab->debug_request("crash-current-page"sv);
    auto registering_tab = browser.open_registering_page();

    // A worker that controlled the page stops once it has no other client.
    registering_tab->run_javascript("claim();"_string);
    Core::EventLoop::current().spin_until([&] { return registering_tab->title() == "claimed"sv; });
    auto& session = registering_tab->page().client().session();
    registering_tab->debug_request("crash-current-page"sv);
    Core::EventLoop::current().spin_until([&] { return !Browser::running_service_worker(session).has_value(); });

    browser.close(move(lost_tab));
    browser.close(move(registering_tab));
}

// A job whose client is lost with its process stops fetching its script, so it holds up no other job of its scope.
TEST_CASE(service_worker_job_of_a_lost_client)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerJobOfALostClient"sv, 120 };
    auto app = TRY_OR_FAIL(environment.create_application());
    Browser browser;

    auto lost_tab = browser.open_page_registering_a_script_that_never_arrives();
    lost_tab->debug_request("crash-current-page"sv);
    auto registering_tab = browser.open_registering_page();

    browser.close(move(lost_tab));
    browser.close(move(registering_tab));
}

// A worker that has a client in its partition runs however long it reports pending events. Once no client remains,
// they hold up its stop until the deadline has passed since then, which reporting none and pending ones again does not
// restart.
TEST_CASE(service_worker_pending_events_deadline_of_the_idle_stop)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerIdleStopDeadline"sv, 120 };
    auto app = TRY_OR_FAIL(environment.create_application());
    Browser browser;

    auto tab = browser.open_registering_page();
    auto& session = tab->page().client().session();
    auto& registry = *session.service_worker_registry;
    auto agent_id = Browser::running_service_worker(session);
    if (!agent_id.has_value()) {
        FAIL("The registered worker does not run");
        return;
    }

    // The worker gets no events, so no report of its own follows.
    registry.service_worker_did_change_pending_events(*agent_id, true);

    // Longer than the deadline in test mode.
    Browser::wait(AK::Duration::from_seconds(15));
    EXPECT(Browser::running_service_worker(session) == agent_id);

    browser.close(move(tab));
    auto closed_at = MonotonicTime::now();
    auto toggle = Core::Timer::create_repeating(AK::Duration::from_milliseconds(500), [&] {
        registry.service_worker_did_change_pending_events(*agent_id, false);
        registry.service_worker_did_change_pending_events(*agent_id, true);
    });
    toggle->start();
    Core::EventLoop::current().spin_until([&] { return !Browser::running_service_worker(session).has_value(); });
    toggle->stop();
    EXPECT(MonotonicTime::now() - closed_at > AK::Duration::from_seconds(5));
}

// A waiting worker takes over once the deadline on pending events has passed since it could, though the active worker
// still reports pending events.
TEST_CASE(service_worker_pending_events_deadline_of_activation)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerActivationDeadline"sv, 120 };
    auto app = TRY_OR_FAIL(environment.create_application());
    Browser browser;

    auto tab = browser.open_updating_page();
    auto& session = tab->page().client().session();
    auto agent_id = Browser::running_service_worker(session);
    if (!agent_id.has_value()) {
        FAIL("The registered worker does not run");
        return;
    }

    // The worker gets no events, so no report of its own follows.
    session.service_worker_registry->service_worker_did_change_pending_events(*agent_id, true);

    tab->run_javascript("update();"_string);
    Core::EventLoop::current().spin_until([&] { return tab->title() == "installed"sv; });
    auto installed_at = MonotonicTime::now();
    Core::EventLoop::current().spin_until([&] { return tab->title() == "activated"sv; });
    EXPECT(MonotonicTime::now() - installed_at > AK::Duration::from_seconds(5));

    browser.close(move(tab));
}

// The deadline lets only the activation go ahead without the active worker's pending events. A client that uses the
// registration past it still holds the activation up, and when that client goes, the unregistered registration's
// waiting worker takes over rather than the registration being cleared.
TEST_CASE(service_worker_pending_events_deadline_lets_only_activation_go_ahead)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerActivationDeadlineHeldUp"sv, 120 };
    auto app = TRY_OR_FAIL(environment.create_application());
    Browser browser;

    auto tab = browser.open_updating_page();
    auto& session = tab->page().client().session();
    auto agent_id = Browser::running_service_worker(session);
    if (!agent_id.has_value()) {
        FAIL("The registered worker does not run");
        return;
    }

    // The worker gets no events, so no report of its own follows.
    session.service_worker_registry->service_worker_did_change_pending_events(*agent_id, true);

    tab->run_javascript("update();"_string);
    Core::EventLoop::current().spin_until([&] { return tab->title() == "installed"sv; });

    // The active worker controls a page of its scope past the deadline.
    auto controlled_tab = browser.open_plain_page();
    EXPECT(Browser::state_of(*controlled_tab).is_controlled);
    Browser::wait(AK::Duration::from_seconds(15));
    EXPECT(tab->title() == "installed"sv);

    tab->run_javascript("unregister();"_string);
    Core::EventLoop::current().spin_until([&] { return tab->title() == "unregistered"sv; });
    browser.close(move(controlled_tab));
    Core::EventLoop::current().spin_until([&] { return tab->title() == "activated"sv || tab->title() == "redundant"sv; });
    EXPECT(tab->title() == "activated"sv);

    browser.close(move(tab));
}
