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
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Socket.h>
#include <LibCore/TCPServer.h>
#include <LibDatabase/Database.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/HeadlessWebView.h>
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
    // A failed deletion followed by a new registration for the same scope used to leave
    // both rows. The replacement's write time determines when to remove the registration.
    store_registration(store, 2, "https://example.com/new/"sv, UnixDateTime::from_milliseconds_since_epoch(2000));
    store_registration(store, 3, "https://example.com/newest/"sv, UnixDateTime::from_milliseconds_since_epoch(9000));
    store_registration(store, 4, "https://example.com/new/"sv, UnixDateTime::from_milliseconds_since_epoch(5000));

    auto& session = WebView::Application::default_session();
    session.service_worker_store = move(owned_store);

    // A clear must report the startup read failure and retry the read once the store is available.
    TRY_OR_FAIL(database->execute_raw("ALTER TABLE ServiceWorkerRegistrations RENAME COLUMN last_write TO unavailable;"sv));
    session.service_worker_registry->load_stored_registrations();
    EXPECT(session.service_worker_registry->clear_registrations_since(UnixDateTime::epoch()).is_error());
    TRY_OR_FAIL(database->execute_raw("ALTER TABLE ServiceWorkerRegistrations RENAME COLUMN unavailable TO last_write;"sv));
    TRY_OR_FAIL(session.service_worker_registry->clear_registrations_since(UnixDateTime::latest()));
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);

    // If the deletion of one scope fails, the other scopes should still be removed.
    // Never delete just one of the two rows for the same scope.
    auto since = UnixDateTime::from_milliseconds_since_epoch(5000);
    TRY_OR_FAIL(database->execute_raw("CREATE TRIGGER refuse_clear BEFORE DELETE ON ServiceWorkerRegistrations WHEN OLD.id = 2 BEGIN SELECT RAISE(ABORT, 'test'); END;"sv));
    EXPECT(!session.service_worker_registry->clear_site_data_since(since));
    EXPECT_EQ(TRY_OR_FAIL(store.load_script_resources(2)).size(), 1u);
    EXPECT_EQ(TRY_OR_FAIL(store.load_script_resources(3)).size(), 0u);
    EXPECT_EQ(TRY_OR_FAIL(store.load_script_resources(4)).size(), 1u);
    TRY_OR_FAIL(database->execute_raw("DROP TRIGGER refuse_clear;"sv));
    EXPECT(session.service_worker_registry->clear_site_data_since(since));
    EXPECT_EQ(stored_scopes(store), Vector { "https://example.com/old/"_string });
    EXPECT_EQ(TRY_OR_FAIL(store.load_script_resources(1)).size(), 1u);
    EXPECT_EQ(TRY_OR_FAIL(store.load_script_resources(2)).size(), 0u);
    EXPECT_EQ(TRY_OR_FAIL(store.load_script_resources(3)).size(), 0u);
    EXPECT_EQ(TRY_OR_FAIL(store.load_script_resources(4)).size(), 0u);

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
navigator.serviceWorker.ready.then(registration => {
    window.worker = registration.active;
    document.title = "ready";
});
function claim() {
    navigator.serviceWorker.ready.then(registration => registration.active.postMessage("claim"));
}
</script>)html"sv;

constexpr auto plain_page = R"html(<!DOCTYPE html><script>
window.marker = 0;
let looks = 0;
window.titleTimer = setInterval(() => {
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
        return URL::Parser::basic_parse(ByteString::formatted("http://127.0.0.1:{}{}", *m_server->local_port(), path)).release_value();
    }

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

        auto path = data.split_view("\r\n"sv)[0].split_view(' ')[1];
        auto is_script = path.starts_with("/worker"sv);
        auto body = registering_page;
        if (is_script)
            body = worker_script;
        else if (path.starts_with("/plain"sv))
            body = plain_page;
        auto response = ByteString::formatted("HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{}",
            is_script ? "text/javascript"sv : "text/html"sv, body.length(), body);
        MUST(connection.socket->write_until_depleted(response.bytes()));
        connection.socket->on_ready_to_read = nullptr;
        connection.data.clear();
    }

    RefPtr<Core::TCPServer> m_server;
    Vector<NonnullOwnPtr<Connection>> m_connections;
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
    auto session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(ServiceWorkerStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    session->service_worker_store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));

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

    // Clearing the old session must stop its worker even if deleting the stored registration fails.
    auto& registry = session->service_worker_registry;
    auto& store = *session->service_worker_store;
    EXPECT_EQ(stored_scopes(store).size(), 1u);
    database->execute_statement(TRY_OR_FAIL(database->prepare_statement("PRAGMA query_only = ON;"sv)), {});
    // A failed save must not make an older registration look newer until restart.
    auto after_save = TRY_OR_FAIL(store.load_registrations()).registrations.first().last_write + AK::Duration::from_milliseconds(1);
    Core::EventLoop::current().spin_until([&] { return UnixDateTime::now() >= after_save; });
    registering_tab->run_javascript(R"js(
        navigator.serviceWorker.ready.then(async registration => {
            await registration.navigationPreload.enable();
            document.title = (await registration.navigationPreload.getState()).enabled ? "enabled" : "failed";
        }).catch(() => document.title = "failed");
    )js"_string);
    Core::EventLoop::current().spin_until([&] { return registering_tab->title() != "claimed"sv; });
    EXPECT_EQ(registering_tab->title(), "enabled"sv);
    EXPECT(!TRY_OR_FAIL(store.load_registrations()).registrations.first().navigation_preload_enabled);
    EXPECT(registry->clear_site_data_since(after_save));

    auto since = UnixDateTime::from_milliseconds_since_epoch(0);
    EXPECT(!registry->clear_site_data_since(since));
    registering_tab->run_javascript(R"js(
        navigator.serviceWorker.getRegistrations().then(registrations => {
            document.title = worker.state + " " + registrations.length;
        });
    )js"_string);
    Core::EventLoop::current().spin_until([&] { return registering_tab->title() != "enabled"sv; });
    EXPECT_EQ(registering_tab->title(), "redundant 0"sv);

    // A replacement must not hide a row that will return after restart.
    // Other scopes in this partition can still register.
    auto expect_replacement_to_fail = [&] {
        auto title = registering_tab->title();
        registering_tab->run_javascript(R"js(
            navigator.serviceWorker.register("/worker.js").then(
                () => document.title = "registered",
                error => document.title = error.name
            );
        )js"_string);
        Core::EventLoop::current().spin_until([&] { return registering_tab->title() != title; });
        EXPECT_EQ(registering_tab->title(), "TypeError"sv);
    };
    expect_replacement_to_fail();
    registering_tab->run_javascript(R"js(
        navigator.serviceWorker.register("/worker.js", { scope: "/other/" })
            .then(registration => registration.unregister())
            .then(removed => document.title = removed ? "other" : "failed", error => document.title = "failed");
    )js"_string);
    Core::EventLoop::current().spin_until([&] { return registering_tab->title().is_one_of("other"sv, "failed"sv); });
    EXPECT_EQ(registering_tab->title(), "other"sv);

    // Keep retrying just the matching stored rows after the live registration is gone.
    TRY_OR_FAIL(registry->clear_registrations_since(since, [](auto const&) { return false; }));
    EXPECT(registry->clear_site_data_since(UnixDateTime::now() + AK::Duration::from_seconds(60)));
    EXPECT(!registry->clear_site_data_since(since));
    EXPECT_EQ(stored_scopes(store).size(), 1u);
    database->execute_statement(TRY_OR_FAIL(database->prepare_statement("PRAGMA query_only = OFF;"sv)), {});

    // Registering again now removes the old row and stores its replacement.
    since = UnixDateTime::now();
    registering_tab->reload();
    Core::EventLoop::current().spin_until([&] { return registering_tab->title() == "ready"sv; });
    registering_tab->run_javascript("claim();"_string);
    Core::EventLoop::current().spin_until([&] { return registering_tab->title() == "claimed"sv; });
    EXPECT_EQ(stored_scopes(store).size(), 1u);

    // Unregister while the worker still controls a client. Its pending
    // deletion also has to finish before the scope can be reused.
    TRY_OR_FAIL(database->execute_raw("CREATE TRIGGER refuse_clear BEFORE DELETE ON ServiceWorkerRegistrations BEGIN SELECT RAISE(ABORT, 'test'); END;"sv));
    registering_tab->run_javascript(R"js(
        navigator.serviceWorker.ready.then(async registration => {
            document.title = await registration.unregister() ? worker.state : "failed";
        });
    )js"_string);
    Core::EventLoop::current().spin_until([&] { return registering_tab->title() != "claimed"sv; });
    EXPECT_EQ(registering_tab->title(), "activated"sv);
    expect_replacement_to_fail();
    EXPECT(!registry->clear_site_data_since(since));
    EXPECT_EQ(stored_scopes(store).size(), 1u);
    TRY_OR_FAIL(database->execute_raw("DROP TRIGGER refuse_clear;"sv));

    EXPECT(TRY_OR_FAIL(store.load_registrations()).registrations.first().last_write.milliseconds_since_epoch() >= since.milliseconds_since_epoch());

    // Simulate the clock moving back after a failed clear. A retry after
    // restart must still find this registration, even if it is saved again.
    since = UnixDateTime::now() + AK::Duration::from_seconds(600);
    auto update = TRY_OR_FAIL(database->prepare_statement("UPDATE ServiceWorkerRegistrations SET last_write = ?;"sv));
    database->execute_statement(update, {}, since + AK::Duration::from_seconds(60));
    registry = make<WebView::ServiceWorkerRegistry>(*session);
    registry->load_stored_registrations();
    TRY_OR_FAIL(database->execute_raw("PRAGMA query_only = ON;"));
    EXPECT(!registry->clear_site_data_since(since));
    TRY_OR_FAIL(database->execute_raw("PRAGMA query_only = OFF;"));

    registry = make<WebView::ServiceWorkerRegistry>(*session);
    TRY_OR_FAIL(database->execute_raw("ALTER TABLE ServiceWorkerRegistrations RENAME COLUMN last_write TO unavailable;"sv));
    registry->load_stored_registrations();

    // Ask for ready before the registry can read the stored worker. Each getRegistration() makes a
    // round trip to the registry so we can check the result without waiting on a promise that may hang.
    tab_of_the_same_session->run_javascript(R"js(
        clearInterval(window.titleTimer);
        navigator.serviceWorker.ready.then(registration => window.readyRegistration = registration);
        navigator.serviceWorker.getRegistration().then(registration => document.title = registration ? "found" : "waiting");
    )js"_string);
    Core::EventLoop::current().spin_until([&] { return tab_of_the_same_session->title().is_one_of("found"sv, "waiting"sv); });
    EXPECT_EQ(tab_of_the_same_session->title(), "waiting"sv);

    TRY_OR_FAIL(database->execute_raw("ALTER TABLE ServiceWorkerRegistrations RENAME COLUMN unavailable TO last_write;"sv));
    EXPECT(registry->clear_site_data_since(since + AK::Duration::from_seconds(120)));
    tab_of_the_same_session->run_javascript(R"js(
        navigator.serviceWorker.getRegistration().then(registration => {
            document.title = registration?.active && registration === window.readyRegistration ? "ready" : "failed";
        });
    )js"_string);
    Core::EventLoop::current().spin_until([&] { return tab_of_the_same_session->title().is_one_of("ready"sv, "failed"sv); });
    EXPECT_EQ(tab_of_the_same_session->title(), "ready"sv);

    tab_of_the_same_session->run_javascript(R"js(
        readyRegistration.navigationPreload.enable().then(() => document.title = "enabled", () => document.title = "failed");
    )js"_string);
    Core::EventLoop::current().spin_until([&] { return tab_of_the_same_session->title() != "ready"sv; });
    EXPECT_EQ(tab_of_the_same_session->title(), "enabled"sv);

    // Flush the deferred save before checking the persisted time.
    EXPECT(registry->clear_site_data_since(UnixDateTime::latest()));
    auto stored = TRY_OR_FAIL(store.load_registrations());
    EXPECT_EQ(stored.registrations.size(), 1u);
    auto const& registration = stored.registrations.first();
    EXPECT(registration.navigation_preload_enabled);
    EXPECT(registration.last_write >= since);
    EXPECT(registry->clear_site_data_since(since));
    EXPECT(stored_scopes(store).is_empty());
    EXPECT(TRY_OR_FAIL(store.load_script_resources(registration.active_worker->id)).is_empty());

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
