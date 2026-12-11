/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/HashMap.h>
#include <AK/IPv4Address.h>
#include <AK/LexicalPath.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/StringBuilder.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Socket.h>
#include <LibCore/TCPServer.h>
#include <LibDatabase/Database.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibURL/Site.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ServiceWorkerCacheStore.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/ServiceWorkerStore.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>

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

TEST_CASE(stored_scripts_are_charged_when_they_load_and_released_when_their_worker_is_discarded)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerRegistryCharges"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(ServiceWorkerStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto owned_store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));
    store_registration(*owned_store, 1, "https://example.com/first/"sv, UnixDateTime::from_milliseconds_since_epoch(1000));
    store_registration(*owned_store, 2, "https://example.com/second/"sv, UnixDateTime::from_milliseconds_since_epoch(1000));
    auto charged_size_of_one = TRY_OR_FAIL(owned_store->size_of_script_resources(1));
    EXPECT(charged_size_of_one > 0);

    auto& session = WebView::Application::default_session();
    session.service_worker_store = move(owned_store);
    auto& registry = *session.service_worker_registry;
    WebView::ServiceWorkerPartition partition {
        .storage_key = { .origin = url("https://example.com"sv).origin() },
        .top_level_site = "https://example.com"_utf16,
        .has_cross_site_ancestor = false,
    };
    EXPECT_EQ(registry.usage_for_testing(partition), 0u);

    registry.load_stored_registrations();
    EXPECT_EQ(registry.usage_for_testing(partition), 2 * charged_size_of_one);

    // The reload discards the workers it loaded, and loads them again.
    registry.reload_stored_registrations_for_testing(url("https://example.com"sv).origin());
    EXPECT_EQ(registry.usage_for_testing(partition), 2 * charged_size_of_one);
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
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
        return url("127.0.0.1"sv, path);
    }

    URL::URL url(StringView host, StringView path) const
    {
        return URL::Parser::basic_parse(ByteString::formatted("http://{}:{}{}", host, *m_server->local_port(), path)).release_value();
    }

    // Serves the body at the path, in place of the pages above.
    void serve(StringView path, StringView content_type, StringView body)
    {
        m_routes.set(path, response_of(content_type, body));
    }

    // Serves the start of a body of the length at the path, and none of the rest.
    void serve_the_start(StringView path, StringView content_type, StringView start, size_t length)
    {
        m_routes.set(path, response_of(content_type, start, length));
    }

    // Redirects a request for the path to the location.
    void redirect(StringView path, StringView location)
    {
        m_routes.set(path, ByteString::formatted("HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n", location));
    }

    // Closes the connection of a request for the path without a response.
    void fail(StringView path)
    {
        m_routes.set(path, ByteString {});
    }

private:
    struct Connection {
        AK_ALLOC_WITH_KMALLOC;

        NonnullOwnPtr<Core::TCPSocket> socket;
        ByteBuffer data {};
    };

    static ByteString response_of(StringView content_type, StringView body, Optional<size_t> length = {})
    {
        return ByteString::formatted("HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{}",
            content_type, length.value_or(body.length()), body);
    }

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

        auto path = data.split_view("\r\n"sv)[0].split_view(' ')[1];
        ByteString response;
        if (auto served = m_routes.get(ByteString { path }); served.has_value())
            response = *served;
        else if (path.starts_with("/worker"sv))
            response = response_of("text/javascript"sv, worker_script);
        else if (path.starts_with("/plain"sv))
            response = response_of("text/html"sv, plain_page);
        else if (path.starts_with("/blank"sv))
            response = response_of("text/html"sv, "<!DOCTYPE html>"sv);
        else
            response = response_of("text/html"sv, registering_page);
        connection.socket->on_ready_to_read = nullptr;
        connection.data.clear();
        if (response.is_empty()) {
            connection.socket->close();
            return;
        }
        MUST(connection.socket->write_until_depleted(response.bytes()));
    }

    RefPtr<Core::TCPServer> m_server;
    Vector<NonnullOwnPtr<Connection>> m_connections;
    HashMap<ByteString, ByteString> m_routes;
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

    Tab open_blank_page(WebView::IsPrivate is_private, StringView host = "127.0.0.1"sv)
    {
        auto url = m_server.url(host, "/blank"sv);
        auto tab = WebView::HeadlessWebView::create(m_theme, { 800, 600 }, is_private);
        bool loaded = false;
        tab->on_load_finish = [&](URL::URL const& loaded_url) {
            if (loaded_url == url)
                loaded = true;
        };
        tab->load_from_browser_ui(url);
        Core::EventLoop::current().spin_until([&] { return loaded; });
        tab->on_load_finish = nullptr;
        return tab;
    }

    PageServer& server() { return m_server; }

    // Evaluates the expression in the tab's page, and returns the string that it settles with, or the name of the error
    // that it throws.
    static ByteString outcome_of(WebView::HeadlessWebView& tab, StringView expression)
    {
        static size_t s_last_evaluation = 0;
        auto prefix = ByteString::formatted("outcome {}: ", ++s_last_evaluation);
        tab.run_javascript(MUST(String::formatted(R"js((async () => {{
            try {{
                document.title = "{}" + await ({});
            }} catch (error) {{
                document.title = "{}" + error.name;
            }}
        }})();)js",
            prefix, expression, prefix)));
        Optional<ByteString> outcome;
        Core::EventLoop::current().spin_until([&] {
            auto title = tab.title().to_byte_string();
            if (!title.starts_with(prefix))
                return false;
            outcome = title.substring(prefix.length());
            return true;
        });
        return outcome.release_value();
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

private:
    Tab open(StringView path, WebView::IsPrivate is_private = WebView::IsPrivate::Yes)
    {
        auto tab = WebView::HeadlessWebView::create(m_theme, { 800, 600 }, is_private);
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

static void a_worker_whose_script_the_quotas_have_no_room_for_is_refused(Browser& browser)
{
    browser.server().serve("/quota/worker.js"sv, "text/javascript"sv, "// A worker."sv);
    auto tab = browser.open_blank_page(WebView::IsPrivate::No);
    auto& registry = *tab->page().client().session().service_worker_registry;
    auto register_worker = "navigator.serviceWorker.register('/quota/worker.js').then(() => 'registered')"sv;

    WebView::ServiceWorkerCacheStorage::Quotas quotas;
    quotas.of_partition = 4;
    registry.set_quotas_for_testing(quotas);
    EXPECT_EQ(Browser::outcome_of(*tab, register_worker), "TypeError"sv);

    registry.set_quotas_for_testing({});
    EXPECT_EQ(Browser::outcome_of(*tab, register_worker), "registered"sv);
    browser.close(move(tab));
}

static ByteString register_worker(StringView script_path)
{
    return ByteString::formatted("navigator.serviceWorker.register('{}').then(() => 'registered')", script_path);
}

static ByteString register_and_activate(StringView script_path)
{
    return ByteString::formatted(R"js(navigator.serviceWorker.register('{}').then(registration => new Promise(resolve => {{
        const worker = registration.installing;
        worker.addEventListener('statechange', () => {{
            if (worker.state === 'activated')
                resolve(worker.state);
        }});
    }})))js",
        script_path);
}

static ByteString update(StringView scope)
{
    return ByteString::formatted("navigator.serviceWorker.getRegistration('{}').then(registration => registration.update()).then(() => 'updated')", scope);
}

static void a_pool_that_runs_all_the_updates_it_can_leaves_other_sites_free_to_register(Browser& browser)
{
    auto& server = browser.server();
    auto tab = browser.open_blank_page(WebView::IsPrivate::No);
    auto tab_of_other_site = browser.open_blank_page(WebView::IsPrivate::No, "localhost"sv);
    auto& registry = *tab->page().client().session().service_worker_registry;

    // The script fetch of each of these jobs gets the start of its script, and waits for the rest.
    StringBuilder registrations;
    for (size_t i = 0; i < WebView::ServiceWorkerRegistry::MAX_RUNNING_UPDATES_PER_POOL; ++i) {
        auto path = ByteString::formatted("/pool/{}/worker.js", i);
        server.serve_the_start(path, "text/javascript"sv, "// The start."sv, 1 * KiB);
        registrations.appendff("navigator.serviceWorker.register('{}');", path);
    }
    tab->run_javascript(registrations.to_string_without_validation());

    server.serve("/pool/last/worker.js"sv, "text/javascript"sv, "// A worker."sv);
    server.serve("/other/worker.js"sv, "text/javascript"sv, "// A worker."sv);
    EXPECT_EQ(Browser::outcome_of(*tab, register_worker("/pool/last/worker.js"sv)), "TypeError"sv);
    EXPECT_EQ(Browser::outcome_of(*tab_of_other_site, register_worker("/other/worker.js"sv)), "registered"sv);

    // The reload ends the jobs that wait.
    registry.reload_stored_registrations_for_testing(server.url("/"sv).origin());
    EXPECT_EQ(Browser::outcome_of(*tab, register_worker("/pool/last/worker.js"sv)), "registered"sv);
    browser.close(move(tab));
    browser.close(move(tab_of_other_site));
}

static void an_update_check_holds_imported_scripts_that_changed_up_to_a_limit(Browser& browser)
{
    auto& server = browser.server();
    server.serve("/imports/worker.js"sv, "text/javascript"sv, "importScripts('a.js', 'b.js');"sv);
    server.serve("/imports/a.js"sv, "text/javascript"sv, "// a"sv);
    server.serve("/imports/b.js"sv, "text/javascript"sv, "// b"sv);
    auto tab = browser.open_blank_page(WebView::IsPrivate::No);
    auto& registry = *tab->page().client().session().service_worker_registry;
    EXPECT_EQ(Browser::outcome_of(*tab, register_and_activate("/imports/worker.js"sv)), "activated"sv);

    // Neither the quotas nor the update check have room for a byte, and an update to the same bytes takes none.
    WebView::ServiceWorkerCacheStorage::Quotas quotas;
    quotas.of_partition = 1;
    registry.set_quotas_for_testing(quotas);
    registry.set_max_size_of_changed_imports_for_testing(1);
    EXPECT_EQ(Browser::outcome_of(*tab, update("/imports/"sv)), "updated"sv);
    registry.set_quotas_for_testing({});

    server.serve("/imports/b.js"sv, "text/javascript"sv, "// b, changed"sv);
    EXPECT_EQ(Browser::outcome_of(*tab, update("/imports/"sv)), "TypeError"sv);

    registry.set_max_size_of_changed_imports_for_testing(WebView::ServiceWorkerRegistry::MAX_SIZE_OF_CHANGED_IMPORTS);
    EXPECT_EQ(Browser::outcome_of(*tab, update("/imports/"sv)), "updated"sv);
    browser.close(move(tab));
}

static void an_update_takes_the_room_of_the_worker_it_replaces(Browser& browser)
{
    auto& server = browser.server();
    server.serve("/replaced/worker.js"sv, "text/javascript"sv, "importScripts('import.js');"sv);
    server.serve("/replaced/import.js"sv, "text/javascript"sv, "// Version 1"sv);
    auto tab = browser.open_blank_page(WebView::IsPrivate::No, "localhost"sv);
    auto& registry = *tab->page().client().session().service_worker_registry;
    EXPECT_EQ(Browser::outcome_of(*tab, register_and_activate("/replaced/worker.js"sv)), "activated"sv);
    auto origin = server.url("localhost"sv, "/"sv).origin();
    WebView::ServiceWorkerPartition partition {
        .storage_key = { .origin = origin },
        .top_level_site = URL::Site::serialize_for_partitioning(origin),
        .has_cross_site_ancestor = false,
    };
    auto usage = registry.usage_for_testing(partition);
    EXPECT(usage > 0);

    // With the partition full, an update to scripts of the same sizes takes the room of the worker it replaces.
    WebView::ServiceWorkerCacheStorage::Quotas quotas;
    quotas.of_partition = usage;
    registry.set_quotas_for_testing(quotas);
    server.serve("/replaced/import.js"sv, "text/javascript"sv, "// Version 2"sv);
    auto update_and_activate = R"js(navigator.serviceWorker.getRegistration('/replaced/').then(async registration => {
        await registration.update();
        const worker = registration.installing;
        return new Promise(resolve => {
            worker.addEventListener('statechange', () => {
                if (worker.state === 'activated' || worker.state === 'redundant')
                    resolve(worker.state);
            });
        });
    }))js"sv;
    EXPECT_EQ(Browser::outcome_of(*tab, update_and_activate), "activated"sv);

    // The replaced worker's scripts are released once the new worker takes its place.
    Core::EventLoop::current().spin_until([&] { return registry.usage_for_testing(partition) == usage; });

    // The scripts of an update share the room of the worker it replaces, and a byte more needs room of its own.
    server.serve("/replaced/import.js"sv, "text/javascript"sv, "// Version 33"sv);
    EXPECT_EQ(Browser::outcome_of(*tab, update("/replaced/"sv)), "TypeError"sv);

    // An update that grows its scripts needs room for the growth alone.
    quotas.of_partition = usage + 1;
    registry.set_quotas_for_testing(quotas);
    EXPECT_EQ(Browser::outcome_of(*tab, update_and_activate), "activated"sv);

    registry.set_quotas_for_testing({});
    browser.close(move(tab));
}

// A worker that keeps running for its client after an unregister is charged nothing for stored scripts that it could
// not read back before the store deleted them.
TEST_CASE(scripts_that_cannot_be_read_back_are_not_charged_once_the_store_deletes_them)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerUnreadableScripts"sv, 120 };
    Test::TemporaryDirectory temporary_directory { "TestServiceWorkerUnreadableScripts"sv };
    auto const& directory = temporary_directory.path().string();
    auto app = TRY_OR_FAIL(environment.create_application());

    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(ServiceWorkerStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto& session = WebView::Application::default_session();
    session.service_worker_store = TRY_OR_FAIL(ServiceWorkerStore::create(*database, directory));
    auto& store = *session.service_worker_store;
    auto& registry = *session.service_worker_registry;

    Browser browser;
    auto tab = browser.open_blank_page(WebView::IsPrivate::No);
    EXPECT_EQ(Browser::outcome_of(*tab, register_and_activate("/worker.js"sv)), "activated"sv);
    auto origin = browser.server().url("/"sv).origin();
    WebView::ServiceWorkerPartition partition {
        .storage_key = { .origin = origin },
        .top_level_site = URL::Site::serialize_for_partitioning(origin),
        .has_cross_site_ancestor = false,
    };
    EXPECT(registry.usage_for_testing(partition) > 0);

    // A client keeps the registration and its worker once the registration is unregistered.
    auto client_tab = browser.open_blank_page(WebView::IsPrivate::No);
    EXPECT_EQ(Browser::outcome_of(*client_tab, "navigator.serviceWorker.controller !== null"sv), "true"sv);

    // The store keeps a worker's scripts in a file named after the worker.
    Optional<ServiceWorkerId> worker_id;
    Core::EventLoop::current().spin_until([&] {
        auto registrations = MUST(store.load_registrations()).registrations;
        if (registrations.size() == 1 && registrations.first().active_worker.has_value())
            worker_id = registrations.first().active_worker->id;
        return worker_id.has_value();
    });
    auto file = TRY_OR_FAIL(Core::File::open(ByteString::formatted("{}/Scripts/{}", directory, *worker_id), Core::File::OpenMode::Write | Core::File::OpenMode::Truncate));
    file->close();

    EXPECT_EQ(Browser::outcome_of(*tab, "navigator.serviceWorker.getRegistration().then(registration => registration.unregister())"sv), "true"sv);
    EXPECT_EQ(registry.usage_for_testing(partition), 0u);

    browser.close(move(client_tab));
    browser.close(move(tab));
}

TEST_CASE(service_worker_quotas)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerQuotas"sv, 120 };
    auto app = TRY_OR_FAIL(environment.create_application());
    Browser browser;

    a_worker_whose_script_the_quotas_have_no_room_for_is_refused(browser);
    a_pool_that_runs_all_the_updates_it_can_leaves_other_sites_free_to_register(browser);
    an_update_check_holds_imported_scripts_that_changed_up_to_a_limit(browser);
    an_update_takes_the_room_of_the_worker_it_replaces(browser);
}

// Waits until the store holds a worker of the registration other than the one with the id, and returns its id.
static ServiceWorkerId stored_worker_other_than(ServiceWorkerStore& store, URL::URL const& scope_url, Optional<ServiceWorkerId> other_worker)
{
    Optional<ServiceWorkerId> worker_id;
    Core::EventLoop::current().spin_until([&] {
        for (auto const& registration : MUST(store.load_registrations()).registrations) {
            if (registration.scope_url != scope_url)
                continue;
            for (auto const& worker : { registration.waiting_worker, registration.active_worker }) {
                if (worker.has_value() && other_worker != worker->id)
                    worker_id = worker->id;
            }
        }
        return worker_id.has_value();
    });
    return *worker_id;
}

TEST_CASE(an_update_check_keeps_the_responses_that_it_fetched)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerUpdateCheck"sv, 120 };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(ServiceWorkerStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto& session = WebView::Application::default_session();
    session.service_worker_store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));
    auto& store = *session.service_worker_store;

    Browser browser;
    auto& server = browser.server();
    server.serve("/mixed/worker.js"sv, "text/javascript"sv, "importScripts('same.js', 'changed.js'); try { importScripts('failing.js'); } catch {}"sv);
    server.serve("/mixed/same.js"sv, "text/javascript"sv, "// The same."sv);
    server.serve("/mixed/changed.js"sv, "text/javascript"sv, "// Before."sv);
    server.serve("/mixed/failing.js"sv, "text/javascript"sv, "// Fetched once."sv);
    auto tab = browser.open_blank_page(WebView::IsPrivate::No);
    EXPECT_EQ(Browser::outcome_of(*tab, register_and_activate("/mixed/worker.js"sv)), "activated"sv);
    auto scope_url = server.url("/mixed/"sv);
    auto first_worker = stored_worker_other_than(store, scope_url, {});

    // The import with the same body comes from another URL with other headers, and the fetch of another import fails.
    server.redirect("/mixed/same.js"sv, "/mixed/moved/same.js"sv);
    server.serve("/mixed/moved/same.js"sv, "text/javascript; charset=utf-8"sv, "// The same."sv);
    server.serve("/mixed/changed.js"sv, "text/javascript"sv, "// After."sv);
    server.fail("/mixed/failing.js"sv);
    EXPECT_EQ(Browser::outcome_of(*tab, update("/mixed/"sv)), "updated"sv);

    auto scripts = TRY_OR_FAIL(store.load_script_resources(stored_worker_other_than(store, scope_url, first_worker)));
    auto script_at = [&](StringView path) -> ServiceWorkerScriptResource const& {
        auto script = scripts.find_if([&](auto const& candidate) { return candidate.url == server.url(path); });
        VERIFY(script != scripts.end());
        return *script;
    };
    auto content_type_of = [](ServiceWorkerScriptResource const& script) {
        auto header = script.header_list.find_if([](auto const& candidate) { return candidate.name.equals_ignoring_ascii_case("Content-Type"sv); });
        return header != script.header_list.end() ? header->value : ByteString {};
    };

    auto const& same = script_at("/mixed/same.js"sv);
    EXPECT(same.response_url == server.url("/mixed/moved/same.js"sv));
    EXPECT_EQ(content_type_of(same), "text/javascript; charset=utf-8"sv);
    EXPECT_EQ(StringView { script_at("/mixed/changed.js"sv).body.bytes() }, "// After."sv);
    EXPECT_EQ(script_at("/mixed/failing.js"sv).status, 0u);
    browser.close(move(tab));
}

// Whether the page's usage is more than nothing once it stores something in its caches, and the quota beyond it.
static ByteString usage_and_quota_beyond_it(Browser& browser, WebView::IsPrivate is_private)
{
    auto tab = browser.open_blank_page(is_private);
    auto outcome = Browser::outcome_of(*tab, R"js(caches.open('estimate')
        .then(cache => cache.put('/stored', new Response('stored')))
        .then(() => navigator.storage.estimate())
        .then(estimate => `${estimate.usage > 0} ${estimate.quota - estimate.usage}`))js"sv);
    browser.close(move(tab));
    return outcome;
}

TEST_CASE(storage_estimate_reports_the_same_quota_in_a_private_session_as_in_one_with_a_store)
{
    Test::HeadlessTestEnvironment environment { "TestStorageEstimateQuota"sv, 120 };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(ServiceWorkerStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto& session = WebView::Application::default_session();
    session.service_worker_store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));
    session.service_worker_cache_store = TRY_OR_FAIL(WebView::ServiceWorkerCacheStore::create(*database));
    session.service_worker_registry->load_stored_caches();

    Browser browser;
    auto expected = ByteString::formatted("true {}", 1 * GiB);
    EXPECT_EQ(usage_and_quota_beyond_it(browser, WebView::IsPrivate::No), expected);
    EXPECT_EQ(usage_and_quota_beyond_it(browser, WebView::IsPrivate::Yes), expected);
}

TEST_CASE(service_worker_sessions)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerSessions"sv, 120 };
    auto app = TRY_OR_FAIL(environment.create_application());
    Browser browser;

    worker_of_a_restarted_private_session_claims_only_clients_of_its_session(browser);
}
