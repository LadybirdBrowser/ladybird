/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/File.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/Transport.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebWorkerClient.h>
#include <LibWebView/WorkerAgentManager.h>
#include <WebContent/WebWorkerServerEndpoint.h>

namespace {

Test::PageResponse respond_with_page(StringView path)
{
    if (path == "/held.js"sv)
        return { .content_type = "text/javascript"sv, .body = "onconnect = () => {};"sv, .hold_last_byte = true };
    if (path == "/worker.js"sv)
        return { .content_type = "text/javascript"sv, .body = "postMessage('running');"sv };
    if (path == "/service-worker.js"sv) {
        return {
            .content_type = "text/javascript"sv,
            .body = R"js(
                onmessage = async event => {
                    const workers = await clients.matchAll({ includeUncontrolled: true, type: "worker" });
                    event.source.postMessage(workers.map(worker => worker.url).join());
                };
            )js"sv,
        };
    }
    return { .body = "<!DOCTYPE html><title>loaded</title>"sv };
}

Optional<WebView::CanonicalWorkerEnvironmentSettingsObject const&> worker_settings_for_scheme(StringView scheme)
{
    Optional<WebView::CanonicalWorkerEnvironmentSettingsObject const&> result;
    WebView::WorkerAgentManager::the().for_each_agent_environment([&](auto&, WebView::CanonicalWorkerEnvironmentSettingsObject const& settings, auto const*, auto) {
        if (auto url = settings.creation_url(); url.has_value() && url->scheme() == scheme)
            result = settings;
    });
    return result;
}

// What a compromised renderer can say of a window it hosts: that its document has the URL of another site, and that it
// is cross-origin isolated and requires CORP.
Web::HTML::HostedEnvironmentSettings forged_window_settings(Web::HTML::EnvironmentId id)
{
    auto victim_url = URL::Parser::basic_parse("https://victim.example/"sv).release_value();
    Web::HTML::SerializedPolicyContainer policy_container;
    policy_container.embedder_policy.value = Web::HTML::EmbedderPolicyValue::RequireCorp;
    return {
        .id = move(id),
        .api_base_url = victim_url,
        .policy_container = move(policy_container),
        .cross_origin_isolated_capability = Web::HTML::CanUseCrossOriginIsolatedAPIs::Yes,
        .agent_cluster_id = {},
        .time_origin = 0,
        .global = Web::HTML::HostedEnvironmentSettings::Window { .document_url = victim_url },
    };
}

Web::HTML::WorkerAgentStartRequest worker_start_request(URL::URL url, Web::HTML::AgentType agent_type, Web::HTML::HostedEnvironmentSettings outside_settings, Web::HTML::WorkerAgentOwnerToken owner_token)
{
    return {
        .url = move(url),
        .agent_type = agent_type,
        .type = Web::HTML::WorkerType::Classic,
        .credentials = Web::HTML::RequestCredentials::SameOrigin,
        .name = {},
        .extended_lifetime = false,
        .outside_port = Web::HTML::TransferDataEncoder {},
        .outside_settings = move(outside_settings),
        .owner_token = owner_token,
    };
}

// The first message of the type that the Hub sends a worker over its transport.
template<typename MessageType>
NonnullOwnPtr<MessageType> receive_from_hub(IPC::Transport& transport)
{
    Vector<NonnullOwnPtr<IPC::Message>> connections;
    OwnPtr<MessageType> received;
    VERIFY(Test::spin_until([&] {
        (void)transport.read_as_many_messages_as_possible_without_blocking([&](IPC::Transport::Message&& message) {
            if (received)
                return;
            auto decoded = WebWorkerServerEndpoint::decode_message(message.bytes.bytes(), message.attachments);
            if (decoded.is_error())
                return;
            if (decoded.value()->message_id() != MessageType::static_message_id()) {
                // Dropping ConnectToRequestServer would disconnect the client before the Hub can designate it.
                if (decoded.value()->message_id() == Messages::WebWorkerServer::ConnectToRequestServer::static_message_id())
                    connections.append(decoded.release_value());
                return;
            }
            decoded.value()->set_request_id(IPC::MessageHeader::read(message.bytes.bytes())->request_id);
            received = adopt_own(static_cast<MessageType&>(*decoded.release_value().leak_ptr()));
        });
        return received != nullptr;
    }));
    return received.release_nonnull();
}

void expect_hub_records(Web::HTML::SerializedEnvironmentSettingsObject const& settings, WebView::CanonicalDocument const& document)
{
    auto const& environment = document.relevant_global_object().relevant_settings_object();
    EXPECT(settings.id == environment.id());
    EXPECT(settings.origin == document.origin());
    EXPECT(settings.environment.creation_url == document.creation_url());
    EXPECT(settings.environment.top_level_creation_url == environment.top_level_creation_url());
    EXPECT(settings.environment.top_level_origin == environment.top_level_origin());
    EXPECT(!settings.has_cross_site_ancestor);
    EXPECT(!settings.is_part_of_the_browser);
    EXPECT_EQ(settings.cross_origin_isolated_capability, Web::HTML::CanUseCrossOriginIsolatedAPIs::No);
    EXPECT_EQ(settings.agent_cluster_cross_origin_isolation_mode, Web::HTML::CrossOriginIsolationMode::None);
    EXPECT(settings.prohibits_mixed_security_contexts == Web::MixedContent::ProhibitsMixedSecurityContexts::ProhibitsMixedSecurityContexts);
    EXPECT(settings.policy_container.embedder_policy.value == document.embedder_policy().value);
    auto const* window = settings.global.get_pointer<Web::HTML::SerializedWindow>();
    VERIFY(window);
    EXPECT(window->associated_document.relevant_settings_object_policy_container.embedder_policy.value == document.embedder_policy().value);
    EXPECT(window->associated_document.url == document.creation_url());
    EXPECT(window->associated_document.fallback_base_url == document.creation_url());
    EXPECT(window->associated_document.site_for_cookies == document.origin());
    EXPECT(window->associated_document.relevant_settings_object_is_secure_context);
    EXPECT(window->navigable_is_top_level);
}

}

TEST_CASE(a_service_worker_gets_a_process_keyed_by_its_origin)
{
    Test::HeadlessTestEnvironment environment { "TestWorkerSettings"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto& manager = WebView::WorkerAgentManager::the();
    Test::PageServer server { [](StringView) -> Test::PageResponse {
        return { .headers = "Origin-Agent-Cluster: ?1\r\n"sv, .body = "<!DOCTYPE html>"sv };
    } };
    auto url = server.url("localhost"sv, "/sw.js"sv);
    auto agent = TRY_OR_FAIL(manager.start_service_worker_agent(WebView::Application::default_session(), url.origin(), url, url.origin(), false));

    auto& host = *agent.client->host();
    EXPECT(host.isolation_key() == WebView::IsolationKey { url.origin() });
    EXPECT(host.is_available_for_reuse());

    auto view = Test::create_view();
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return !view->is_loading() && view->traversable().active_document().origin() == url.origin(); }));
    auto const& document = view->traversable().active_document();
    VERIFY(host.site_for_image_decoder().has_value());
    EXPECT(host.site_for_image_decoder() == view->page().client().site_for_image_decoder());
    EXPECT(host.can_reuse_for(document));
    EXPECT(host.prepare_to_host(document, WebView::WebContentClient::ProcessUse::Reuse));
    EXPECT(host.isolation_key() == document.isolation_key());
    EXPECT_NE(view->web_content_pid(), host.pid());
    manager.close_service_worker_agent(agent.id);
}

TEST_CASE(a_data_url_shared_worker_in_its_own_process_uses_its_opaque_origin)
{
    Test::HeadlessTestEnvironment environment { "TestWorkerSettings"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [](StringView) -> Test::PageResponse {
        return {
            .headers = "Cross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp\r\n"sv,
            .body = R"html(<!DOCTYPE html><script>
                const worker = new SharedWorker("data:text/javascript,onconnect = event => event.ports[0].postMessage('running');");
                worker.port.onmessage = event => document.title = event.data;
            </script>)html"sv,
        };
    } };
    auto view = Test::create_view();
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return view->title() == "running"sv; }));

    auto& manager = WebView::WorkerAgentManager::the();
    VERIFY(manager.client_count() == 1);
    manager.for_each_agent_environment([&](WebView::WebWorkerClient& worker, auto const& settings, auto const*, auto) {
        EXPECT(worker.host() != &view->page().client());
        EXPECT(settings.origin().is_opaque());
        EXPECT(worker.host()->isolation_key() == WebView::IsolationKey { settings.origin() });
        EXPECT(!worker.host()->site_for_image_decoder().has_value());
    });
}

TEST_CASE(only_workers_of_a_file_origin_in_a_file_process_may_read_files)
{
    Test::HeadlessTestEnvironment environment { "TestWorkerSettings"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto path = ByteString::formatted("{}/page.html", environment.directory());
    auto file = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Write));
    TRY_OR_FAIL(file->write_until_depleted(R"html(<!DOCTYPE html><script>
        const script = new Blob(["postMessage('running')"], { type: "text/javascript" });
        const fromFile = new Worker(URL.createObjectURL(script));
        const fromData = new Worker("data:text/javascript,postMessage('running')");
        let running = 0;
        fromFile.onmessage = fromData.onmessage = () => {
            if (++running === 2)
                document.title = "running";
        };
    </script>)html"sv));
    auto view = Test::create_view();
    view->load_from_browser_ui(URL::create_with_file_scheme(path).release_value());
    VERIFY(Test::spin_until([&] { return view->title() == "running"sv; }));
    VERIFY(view->page().client().may_read_local_files());

    size_t workers = 0;
    WebView::WorkerAgentManager::the().for_each_agent_environment([&](WebView::WebWorkerClient& worker, auto const& settings, auto const*, auto) {
        ++workers;
        EXPECT(worker.host() == &view->page().client());
        EXPECT_EQ(worker.may_read_local_files(), settings.creation_url()->scheme() == "blob"sv);
    });
    EXPECT_EQ(workers, 2u);
}

TEST_CASE(data_url_worker_has_a_cross_site_ancestor)
{
    Test::HeadlessTestEnvironment environment { "TestWorkerSettings"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };

    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return title == "loaded"sv; }));

    view->run_javascript(R"js(
        let running = 0;
        for (const url of ["/worker.js", "data:text/javascript,postMessage('running');"]) {
            new Worker(url).onmessage = () => {
                if (++running === 2)
                    document.title = "running";
            };
        }
    )js"_string);
    EXPECT(Test::spin_until([&] { return title == "running"sv; }));
    view->on_title_change = nullptr;

    auto const& document = view->traversable().active_document();
    VERIFY(document.isolation_key().has_value());
    auto http_worker = worker_settings_for_scheme("http"sv);
    VERIFY(http_worker.has_value());
    EXPECT(!http_worker->has_cross_site_ancestor());
    EXPECT(http_worker->origin() == document.origin());
    EXPECT(http_worker->isolation_key() == document.isolation_key());

    auto data_worker = worker_settings_for_scheme("data"sv);
    VERIFY(data_worker.has_value());
    EXPECT(data_worker->has_cross_site_ancestor());
    EXPECT(data_worker->origin().is_opaque());
    EXPECT(!data_worker->isolation_key().has_value());
}

TEST_CASE(worker_does_not_keep_a_blob_url_entry_of_another_origin)
{
    Test::HeadlessTestEnvironment environment { "TestWorkerSettings"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };

    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return title == "loaded"sv; }));
    view->on_title_change = nullptr;

    auto& page = view->page();
    auto& stub = static_cast<WebContentClientStub&>(page.client());
    auto& store = *page.client().session().blob_url_store;
    auto const& document = view->traversable().active_document();
    auto environment_id = document.relevant_global_object().relevant_settings_object().id();

    auto other_origin = URL::Parser::basic_parse("https://victim.example/"sv)->origin();
    Web::HTML::WorkerAgentOwnerToken owner_token = 0;
    for (auto const& origin : { document.origin(), other_origin }) {
        auto body = "postMessage('running');"sv;
        auto data = MUST(Core::AnonymousBuffer::create_with_size(body.length()));
        body.bytes().copy_to(Bytes { data.data<u8>(), data.size() });
        Web::FileAPI::SerializedBlobURLEntry blob_entry {
            .object = Web::FileAPI::SerializedBlobURLEntry::Blob { .token = 0, .type = "text/javascript"_string, .data = move(data) },
            .origin = origin,
            .environment_policy_container = {},
        };
        auto entry = store.add_an_entry(move(blob_entry), { origin }, WeakPtr<WebView::WebContentClient> {});
        auto worker_url = URL::Parser::basic_parse(entry.url.to_utf8()).release_value();
        worker_url.set_blob_url_entry(URL::BlobURLEntry { .object = URL::BlobURLEntry::Blob { .token = entry.token, .object = nullptr }, .environment = { .origin = document.origin() } });

        auto channel = MUST((IPC::create_channel<WebWorkerClientEndpoint, WebWorkerServerEndpoint>()));
        stub.register_dedicated_worker(page.id(), worker_start_request(worker_url, Web::HTML::AgentType::DedicatedWorker, forged_window_settings(environment_id), ++owner_token), move(channel.first));
        auto transport = MUST(channel.second.handle().create_transport());
        auto start = receive_from_hub<Messages::WebWorkerServer::StartWorker>(*transport);

        auto is_own_origin = origin == document.origin();
        EXPECT_EQ(start->url().blob_url_entry().has_value(), is_own_origin);
        store.remove_entries({ entry.url }, origin, WeakPtr<WebView::WebContentClient> {});
        EXPECT_EQ(store.resolve(entry.url, entry.token).has_value(), is_own_origin);
    }
}

TEST_CASE(shared_worker_loads_an_empty_blob_script)
{
    Test::HeadlessTestEnvironment environment { "TestWorkerSettings"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [](StringView) -> Test::PageResponse {
        return { .body = R"html(<!DOCTYPE html><script>
            const url = URL.createObjectURL(new Blob([], { type: "text/javascript" }));
            const worker = new SharedWorker(url);
            URL.revokeObjectURL(url);
        </script>)html"sv };
    } };
    auto view = Test::create_view();
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));

    // An empty script can't signal that it loaded by posting a message.
    EXPECT(Test::spin_until([] {
        bool ready = false;
        WebView::WorkerAgentManager::the().for_each_agent_environment([&](auto&, auto const& settings, auto const*, auto type) {
            if (type == Web::HTML::AgentType::SharedWorker)
                ready = settings.execution_ready_flag();
        });
        return ready;
    }));
}

// A worker, and a service worker job, takes the Hub's records of the environment that starts it, which its process
// names by ID, whatever that process says of it.
TEST_CASE(worker_settings_are_the_hubs)
{
    Test::HeadlessTestEnvironment environment { "TestWorkerSettings"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };

    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return title == "loaded"sv; }));
    view->on_title_change = nullptr;

    auto& page = view->page();
    auto& stub = static_cast<WebContentClientStub&>(page.client());
    auto const& document = view->traversable().active_document();
    auto environment_id = document.relevant_global_object().relevant_settings_object().id();
    VERIFY(document.relevant_global_object().relevant_settings_object().is_secure_context());
    auto worker_url = server.url("localhost"sv, "/held.js"sv);

    auto dedicated_channel = MUST((IPC::create_channel<WebWorkerClientEndpoint, WebWorkerServerEndpoint>()));
    stub.register_dedicated_worker(page.id(), worker_start_request(worker_url, Web::HTML::AgentType::DedicatedWorker, forged_window_settings(environment_id), 1), move(dedicated_channel.first));
    auto dedicated_transport = MUST(dedicated_channel.second.handle().create_transport());
    auto dedicated_start = receive_from_hub<Messages::WebWorkerServer::StartWorker>(*dedicated_transport);
    expect_hub_records(dedicated_start->outside_settings(), document);

    // A shared worker, and an owner that connects to it later.
    auto shared_start = stub.start_worker_agent(page.id(), worker_start_request(worker_url, Web::HTML::AgentType::SharedWorker, forged_window_settings(environment_id), 2));
    VERIFY(shared_start.agent_id() != 0);
    VERIFY(shared_start.worker_end().has_value());
    auto shared_transport = MUST(shared_start.worker_end()->handle().create_transport());
    auto shared_worker_start = receive_from_hub<Messages::WebWorkerServer::StartWorker>(*shared_transport);
    expect_hub_records(shared_worker_start->outside_settings(), document);
    VERIFY(server.holds_a_response());
    VERIFY(shared_worker_start->script_response().has_value());
    auto const* handle = shared_worker_start->script_response()->body.get_pointer<Web::HTML::NavigationResponseBodyHandle>();
    VERIFY(handle);
    EXPECT(handle->request_server_top_level_site == WebView::network_isolation_top_level_site(document.relevant_global_object().relevant_settings_object()));

    // The URL that the shared worker's process claims does not count.
    WebView::WorkerAgentManager::the().for_each_agent_environment([&](WebView::WebWorkerClient& client, auto const& settings, auto const*, auto agent_type) {
        if (agent_type != Web::HTML::AgentType::SharedWorker)
            return;
        client.did_set_execution_ready_flag(server.url("localhost"sv, "/forged-worker.js"sv));
        EXPECT(settings.execution_ready_flag());
        EXPECT(settings.creation_url() == worker_url);
    });

    auto shared_connect = stub.start_worker_agent(page.id(), worker_start_request(worker_url, Web::HTML::AgentType::SharedWorker, forged_window_settings(environment_id), 3));
    VERIFY(shared_connect.agent_id() == shared_start.agent_id());
    auto shared_worker_connect = receive_from_hub<Messages::WebWorkerServer::ConnectSharedWorker>(*shared_transport);
    expect_hub_records(shared_worker_connect->outside_settings(), document);

    // The worker closes without adopting the lease.
    shared_transport->close();
    EXPECT(Test::spin_until([&] { return server.held_requests_were_cancelled(); }));

    // A service worker registration, whose job waits for the client's DOMContentLoaded.
    auto job = make<Messages::WebContentClient::DidScheduleServiceWorkerJob>(page.id(),
        Web::ServiceWorker::ServiceWorkerJobRequest {
            .job_type = Web::ServiceWorker::ServiceWorkerJobType::Register,
            .client = forged_window_settings(environment_id),
            .scope_url = server.url("localhost"sv, "/"sv),
            .script_url = server.url("localhost"sv, "/service-worker.js"sv),
            .worker_type = Web::HTML::WorkerType::Classic,
            .update_via_cache = Web::ServiceWorker::ServiceWorkerUpdateViaCache::Imports,
            .client_has_dispatched_dom_content_loaded = false,
            .registration_id = {},
        });
    VERIFY(!MUST(stub.handle(move(job))));
    auto job_clients = page.client().session().service_worker_registry->settings_of_job_clients_for_testing();
    VERIFY(job_clients.size() == 1);
    expect_hub_records(job_clients.first(), document);
}

// A worker that becomes ready while a service worker looks for its clients has the URL its script was redirected to.
TEST_CASE(service_worker_client_has_the_url_of_the_redirected_worker)
{
    Test::HeadlessTestEnvironment environment { "TestWorkerSettings"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };

    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return title == "loaded"sv; }));
    view->run_javascript(R"js(
        navigator.serviceWorker.onmessage = event => (document.title = event.data);
        navigator.serviceWorker.register("/service-worker.js");
        navigator.serviceWorker.ready.then(() => (document.title = "ready"));
        navigator.serviceWorker.startMessages();
    )js"_string);
    VERIFY(Test::spin_until([&] { return title == "ready"sv; }));

    auto& page = view->page();
    auto& stub = static_cast<WebContentClientStub&>(page.client());
    auto environment_id = view->traversable().active_document().relevant_global_object().relevant_settings_object().id();
    auto channel = MUST((IPC::create_channel<WebWorkerClientEndpoint, WebWorkerServerEndpoint>()));
    stub.register_dedicated_worker(page.id(), worker_start_request(server.url("localhost"sv, "/worker.js"sv), Web::HTML::AgentType::DedicatedWorker, forged_window_settings(environment_id), 1), move(channel.first));
    auto transport = MUST(channel.second.handle().create_transport());

    view->run_javascript("navigator.serviceWorker.ready.then(registration => registration.active.postMessage(null));"_string);
    auto query = receive_from_hub<Messages::WebWorkerServer::RequestServiceWorkerClientSnapshots>(*transport);
    VERIFY(query->client_ids().size() == 1);

    WebView::WebWorkerClient* worker = nullptr;
    WebView::WorkerAgentManager::the().for_each_agent_environment([&](WebView::WebWorkerClient& client, auto const& settings, auto const*, auto) {
        if (settings.id() == query->client_ids().first())
            worker = &client;
    });
    VERIFY(worker);

    auto redirected_url = server.url("localhost"sv, "/redirected-worker.js"sv);
    worker->did_set_execution_ready_flag(redirected_url);
    Web::ServiceWorker::ServiceWorkerClientSnapshot snapshot;
    snapshot.id = query->client_ids().first();
    snapshot.url = URL::Parser::basic_parse("https://victim.example/"sv).release_value();
    snapshot.type = Web::Bindings::ClientType::Worker;
    auto response = MUST(Messages::WebWorkerServer::RequestServiceWorkerClientSnapshotsResponse::static_encode({ &snapshot, 1 }));
    response.set_request_id(query->request_id());
    MUST(response.transfer_message(*transport));

    VERIFY(Test::spin_until([&] { return title != "ready"sv; }));
    EXPECT_EQ(title, Utf16String::from_utf8(redirected_url.serialize()));
    view->on_title_change = nullptr;
}

// A shared worker with an extended lifetime outlives its owners, and stays third-party if they were.
TEST_CASE(shared_worker_keeps_its_site_for_cookies_without_owners)
{
    Test::HeadlessTestEnvironment environment { "TestWorkerSettings"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };

    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return title == "loaded"sv; }));
    view->run_javascript(MUST(String::formatted(R"js(
        const frame = document.createElement("iframe");
        frame.onload = () => (document.title = "framed");
        frame.src = "{}";
        document.body.append(frame);
    )js",
        server.url("127.0.0.1"sv, "/"sv))));
    VERIFY(Test::spin_until([&] { return title == "framed"sv; }));
    view->on_title_change = nullptr;

    auto& traversable = view->traversable();
    VERIFY(traversable.children().size() == 1);
    auto& frame = *traversable.children().first();
    auto frame_page = traversable.page_hosting(frame);
    VERIFY(frame_page);
    auto& stub = static_cast<WebContentClientStub&>(frame_page->client());
    auto environment_id = frame.active_document().relevant_global_object().relevant_settings_object().id();

    auto request = worker_start_request(server.url("127.0.0.1"sv, "/worker.js"sv), Web::HTML::AgentType::SharedWorker, forged_window_settings(environment_id), 1);
    request.extended_lifetime = true;
    auto started = stub.start_worker_agent(frame_page->id(), move(request));
    VERIFY(started.agent_id() != 0);

    auto site_for_cookies = [] {
        Optional<URL::Origin> site_for_cookies;
        WebView::WorkerAgentManager::the().for_each_agent_environment([&](auto&, WebView::CanonicalWorkerEnvironmentSettingsObject const& settings, auto const*, auto) {
            site_for_cookies = settings.site_for_cookies();
        });
        return site_for_cookies;
    };
    VERIFY(site_for_cookies().has_value());
    EXPECT(site_for_cookies()->is_opaque());

    stub.close_worker_agent(frame_page->id(), started.agent_id(), 1);
    VERIFY(site_for_cookies().has_value());
    EXPECT(site_for_cookies()->is_opaque());
}
