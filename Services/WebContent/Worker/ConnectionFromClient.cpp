/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <LibCore/EventLoop.h>
#include <LibFetch/Fetch/Engine/WholeBodyRead.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibGC/Function.h>
#include <LibRequests/RequestClient.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Compositor/CompositorConnection.h>
#include <LibWeb/ContentSecurityPolicy/BlockingAlgorithms.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/HTML/BroadcastChannel.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventLoop/Task.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/ScriptAbortHandle.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/WorkerAgentParent.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/MediaClient/Client.h>
#include <LibWeb/PermissionsAPI/Permissions.h>
#include <LibWeb/Platform/FontPlugin.h>
#include <LibWeb/Platform/ImageDecoder.h>
#include <LibWeb/ServiceWorker/ServiceWorkerContainer.h>
#include <LibWeb/WebLocks/AbstractOperations.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransformer.h>
#include <LibWeb/WebRTC/TransformedAudioSink.h>
#include <WebContent/Worker/ConnectionFromClient.h>
#include <WebContent/Worker/DedicatedWorkerThreadLink.h>
#include <WebContent/Worker/PageHost.h>
#include <WebContent/Worker/ServiceWorkerHost.h>
#include <WebContent/Worker/WorkerHost.h>
#include <WebContent/Worker/WorkerThread.h>

namespace WebWorker {

void ConnectionFromClient::connect_to_request_server(IPC::ChannelEnd<RequestClientEndpoint> end, int client_id, Optional<Utf16String> top_level_site)
{
    // NB: Without a client a fetch fails as a network error, and without a loader it would take the whole process down.
    if (!Web::ResourceLoader::is_initialized())
        Web::ResourceLoader::initialize(GC::Heap::the());
    Web::ResourceLoader::the().set_host_permission_connector([this](auto const& url) { return connect_for_host_permission(url); });

    if (auto request_client = end.connect<Requests::RequestClient>(client_id); request_client.is_error())
        dbgln("Failed to connect to resource loader: {}", request_client.error());
    else
        Web::ResourceLoader::the().set_client(top_level_site, request_client.release_value());

    // A real connection loss defers this callback. Exercise the case where the replacement connection arrives before
    // that deferred callback runs.
    if (auto request_server_died_callback = move(m_request_server_died_callback_for_testing))
        request_server_died_callback();
}

RefPtr<Requests::RequestClient> ConnectionFromClient::connect_for_host_permission(URL::URL const& url)
{
    auto response = send_sync_but_allow_failure<Messages::WebWorkerClient::DidRequestConnectionForHostPermission>(url);
    if (!response)
        return {};
    auto end = response->take_end();
    if (!end.has_value())
        return {};
    auto request_client = end->connect<Requests::RequestClient>(response->client_id());
    if (request_client.is_error()) {
        dbgln("Failed to connect to the RequestServer of {}: {}", url.serialized_host(), request_client.error());
        return {};
    }
    return request_client.release_value();
}

void ConnectionFromClient::simulate_request_server_connection_loss_and_reconnect_for_testing(IPC::ChannelEnd<RequestClientEndpoint> replacement_end, int client_id, Optional<Utf16String> top_level_site)
{
    if (auto disconnected_client = Web::ResourceLoader::the().take_client_for_testing(top_level_site))
        m_request_server_died_callback_for_testing = move(disconnected_client->on_request_server_died);

    connect_to_request_server(move(replacement_end), client_id, move(top_level_site));
}

void ConnectionFromClient::connect_to_compositor(ReplacesLostConnection replaces_lost_connection)
{
    // NB: This process may host a page too, so a worker without a compositor goes on without one.
    auto channel = IPC::create_channel<CompositorWebContentClientEndpoint, CompositorWebContentServerEndpoint>();
    if (channel.is_error()) {
        dbgln("Failed to connect to the compositor: {}", channel.error());
        m_did_ask_for_compositor_connection = false;
        return;
    }
    // NB: What the worker draws first waits in the channel. After a loss it draws again once it is told of the new
    //     connection, which would be lost as well while the browser has yet to notice that the Compositor is gone.
    if (replaces_lost_connection == ReplacesLostConnection::No && !take_up_compositor_connection(channel.value().first))
        return;
    auto previous_compositor_generation = exchange(m_compositor_generation, {});
    auto request = ++m_last_compositor_connection_request;
    async_request_compositor_connection(channel.value().second, agent_requests().track([this, request, previous_compositor_generation, replaces_lost_connection, end = move(channel.value().first)](IPC::ReplyOr<u64> compositor_generation) {
        if (request != m_last_compositor_connection_request)
            return;
        if (compositor_generation.is_error()) {
            m_did_ask_for_compositor_connection = false;
            return;
        }
        m_compositor_generation = compositor_generation.value();
        // NB: A connection that was lost before its answer came may have been to the same Compositor.
        if (previous_compositor_generation.has_value() && m_compositor_generation != previous_compositor_generation)
            m_compositor_connection_losses.forget();
        if (replaces_lost_connection == ReplacesLostConnection::Yes && take_up_compositor_connection(end))
            m_page_host->compositor_process_reconnected();
    }));
}

bool ConnectionFromClient::take_up_compositor_connection(IPC::ChannelEnd<CompositorWebContentClientEndpoint> const& end)
{
    auto connection = Web::Compositor::CompositorConnection::create(end, *this);
    if (connection.is_error()) {
        dbgln("Failed to connect to the compositor: {}", connection.error());
        m_did_ask_for_compositor_connection = false;
        return false;
    }
    m_compositor_connection = connection.release_value();
    return true;
}

void ConnectionFromClient::compositor_was_lost()
{
    m_page_host->compositor_process_lost();
    // NB: Without another connection, the worker waits for the next Compositor.
    if (m_compositor_connection_losses.may_reconnect_after_another())
        connect_to_compositor(ReplacesLostConnection::Yes);
}

void ConnectionFromClient::compositor_process_reconnected(u64 compositor_generation)
{
    // NB: The channel of a request that has no answer yet goes to this Compositor, or to one after it.
    if (!m_did_ask_for_compositor_connection || !m_compositor_generation.has_value() || *m_compositor_generation >= compositor_generation)
        return;
    // NB: The connection to the Compositor that went away may not have noticed yet, and must not later tell the page
    //     of a loss that this already did.
    if (m_compositor_connection)
        m_compositor_connection->stop_telling_client();
    m_page_host->compositor_process_lost();
    m_compositor_connection = nullptr;
    m_compositor_connection_losses.forget();
    m_did_ask_for_compositor_connection = false;
    m_page_host->compositor_process_reconnected();
}

Web::Compositor::CompositorConnection* ConnectionFromClient::compositor_process_connection()
{
    // NB: Few workers ever draw, so a worker connects when it first has something for the compositor. It asks once for
    //     each Compositor process, and again when it loses the connection to one.
    if (!exchange(m_did_ask_for_compositor_connection, true))
        connect_to_compositor(ReplacesLostConnection::No);
    if (!m_compositor_connection || !m_compositor_connection->is_open())
        return nullptr;
    return m_compositor_connection.ptr();
}

void ConnectionFromClient::set_site_compatibility_data(JsonValue data)
{
    auto parsed_data = Web::SiteCompatibilityData::from_json(data);
    if (parsed_data.is_error()) {
        warnln("Ignoring invalid site compatibility data: {}", parsed_data.error());
        return;
    }
    Web::set_site_compatibility_data(parsed_data.release_value());
}

void ConnectionFromClient::set_permission_snapshot(Web::Permissions::PermissionSnapshot snapshot)
{
    Web::PermissionsAPI::apply_snapshot(snapshot);
}

void ConnectionFromClient::set_user_agent(String user_agent)
{
    Web::update_loader_config([&](auto& config) { config.user_agent = move(user_agent); });
}

void ConnectionFromClient::set_navigator_compatibility_mode(Web::NavigatorCompatibilityMode mode)
{
    Web::ResourceLoader::set_navigator_compatibility_mode(mode);
}

void ConnectionFromClient::set_preferred_languages(Vector<String> preferred_languages)
{
    Web::update_loader_config([&](auto& config) { config.preferred_languages = move(preferred_languages); });
}

void ConnectionFromClient::close_worker()
{
    m_was_told_to_close = true;
    begin_closing();
}

void ConnectionFromClient::begin_closing()
{
    cancel_script_body_read();
    if (m_worker_host && m_worker_host->global_scope()) {
        m_worker_host->terminate();
        return;
    }
    if (m_service_worker_host) {
        m_service_worker_host->terminate();
        return;
    }
    Web::HTML::request_script_interrupt();
    Web::HTML::current_event_loop().destroy_once_script_has_finished();
}

void ConnectionFromClient::die()
{
    if (m_shutdown_finished)
        return;

    m_lost_browser_connection = true;
    begin_closing();
}

void ConnectionFromClient::did_lose_peer_during_sync_request()
{
    // NB: Whatever made the request cannot be unwound from here, and a thread cannot take its process with it. So, the
    //     script stops, and the request fails. That is every caller's to handle, as the connection is shut down from the
    //     event loop the script returns to.
    m_lost_browser_connection = true;
    m_script_abort_handle->abort_script();
    deferred_invoke([this] {
        shutdown();
    });
}

void ConnectionFromClient::set_up_agent_services()
{
    m_page_host->ensure_compositor_host();
    Web::IndexedDB::set_indexed_db_client(this);

    MediaClient::Client::set_server_connector([this](auto client) {
        async_request_media_server_connection(client);
    });

    Web::Platform::set_image_decoder_host({
        .connect = [this](auto end) { async_request_image_decoder_connection(end); },
        .release = [this] { async_did_release_image_decoder(); },
    });
}

void ConnectionFromClient::shut_down_agent()
{
    // NB: The browser may end the process as soon as it hears that the worker closed.
    if (Web::ResourceLoader::is_initialized())
        Web::ResourceLoader::the().finish_websockets();
    release_agent_state();
    MediaClient::Client::set_server_connector(nullptr);
    Web::Bindings::shut_down_agent();
    finish_shutdown();
}

void ConnectionFromClient::release_agent_state()
{
    if (is_open())
        async_did_close_worker();

    if (m_dedicated_worker_thread_link) {
        if (m_lost_browser_connection && !m_was_told_to_close)
            m_dedicated_worker_thread_link->report_death_to_owner();
        else
            m_dedicated_worker_thread_link->report_close_to_owner();
    }

    cancel_script_body_read();
    if (m_worker_host && m_worker_host->global_scope())
        m_worker_host->run_closing_steps();
    m_worker_host = nullptr;
    if (m_service_worker_host)
        m_service_worker_host->run_closing_steps();
    m_service_worker_host = nullptr;

    m_transformers.clear();
    m_pending_transform_inits.clear();
    // The callbacks can hold roots in the heap that goes away next. What still runs before that can make requests.
    m_agent_requests.close();
    m_request_server_died_callback_for_testing = nullptr;
    if (m_compositor_connection)
        m_compositor_connection->stop_telling_client();
    m_page_host = nullptr;
}

void ConnectionFromClient::finish_shutdown()
{
    m_shutdown_finished = true;
    m_compositor_connection = nullptr;

    // NB: What the worker reported last still has to reach the client.
    transport().flush();
}

void ConnectionFromClient::request_file(Web::FileRequest request)
{
    async_did_request_file(request.path(), agent_requests().track([finish = move(request.on_file_request_finish)](IPC::ReplyOr<Messages::WebWorkerClient::DidRequestFileResponse> reply) {
        if (reply.is_error()) {
            finish(Error::from_errno(EIO));
            return;
        }
        auto& result = reply.value();
        if (result.error() || !result.file().has_value())
            finish(Error::from_errno(result.error() ? result.error() : EIO));
        else
            finish(result.file()->take_handle());
    }));
}

void ConnectionFromClient::request_extension_resource(URL::URL const& url, StringView method, Optional<URL::URL> const& url_that_redirected, StringView web_request_type, Web::PageClient::ExtensionResourceCallback on_complete)
{
    async_did_request_extension_resource(url, method, url_that_redirected, web_request_type, agent_requests().track([on_complete = move(on_complete)](IPC::ReplyOr<Messages::WebWorkerClient::DidRequestExtensionResourceResponse> reply) {
        if (!reply.is_error())
            on_complete(reply.value().take_data(), reply.value().take_response_headers());
        else
            on_complete({}, {});
    }));
}

void ConnectionFromClient::blob_url_entry_removed(Utf16String url)
{
    if (auto url_record = Web::DOMURL::parse(url.utf16_view()); url_record.has_value())
        Web::FileAPI::remove_entry_from_blob_url_store(*url_record);
}

ConnectionFromClient::ConnectionFromClient(NonnullOwnPtr<IPC::Transport> transport, RefPtr<DedicatedWorkerThreadLink> dedicated_worker_thread_link)
    : IPC::ConnectionFromClient<WebWorkerClientEndpoint, WebWorkerServerEndpoint>(*this, move(transport), 1)
    , m_page_host(PageHost::create(*this))
    , m_dedicated_worker_thread_link(move(dedicated_worker_thread_link))
    , m_script_abort_handle(Web::HTML::surrounding_agent().script_abort_handle())
{
    // The UI process started this worker agent, and die() ends it. So, once the UI process has closed the connection —
    // e.g. because the page terminated the worker while it was still starting — shut down right away, rather than handle
    // startup messages and make sync requests on a closed connection.
    set_peer_owns_this_process(true);

    Web::HTML::current_event_loop().set_on_destroyed([] {
        Core::EventLoop::current().quit(0);
    });

    // NB: The thread that handles close_worker() may be stuck in script, so that message and the loss of the client have
    //     to abort the script from the IO thread, for this thread to get to them at all.
    this->transport().set_incoming_message_observer([script_abort_handle = m_script_abort_handle](ReadonlyBytes message) {
        if (!message.is_empty()) {
            auto header = IPC::MessageHeader::read(message);
            if (!header.has_value() || header->endpoint_magic != WebWorkerServerEndpoint::static_magic() || header->message_id != Messages::WebWorkerServer::CloseWorker::static_message_id())
                return;
        }
        script_abort_handle->abort_script();
    });
}

ConnectionFromClient::~ConnectionFromClient()
{
    Web::IndexedDB::set_indexed_db_client(nullptr);
}

void ConnectionFromClient::indexed_db_events(u64 client_id, ByteBuffer events)
{
    Web::IndexedDB::indexed_db_did_receive_events(client_id, events);
}

Optional<u64> ConnectionFromClient::connect_to_indexed_db(Web::PageId, Web::HTML::EnvironmentId const& environment_id)
{
    auto response = send_sync_but_allow_failure<Messages::WebWorkerClient::ConnectToIndexedDb>(environment_id);
    if (!response)
        return {};
    return response->client_id();
}

void ConnectionFromClient::indexed_db_request(u64 client_id, ReadonlyBytes request)
{
    async_indexed_db_request(client_id, request);
}

void ConnectionFromClient::disconnect_from_indexed_db(u64 client_id)
{
    async_disconnect_from_indexed_db(client_id);
}

Web::Page& ConnectionFromClient::page()
{
    return m_page_host->page();
}

Web::Page const& ConnectionFromClient::page() const
{
    return m_page_host->page();
}

void ConnectionFromClient::start_worker(URL::URL url, Web::HTML::WorkerType type, Web::HTML::RequestCredentials credentials, String name, Web::HTML::TransferDataEncoder implicit_port, Web::HTML::SerializedEnvironmentSettingsObject outside_settings, Web::HTML::AgentType agent_type, URL::Origin origin, Web::HTML::EnvironmentId environment_id, bool has_process_to_itself, Web::HighResolutionTime::DOMHighResTimeStamp unsafe_worker_creation_time, Optional<Web::ServiceWorker::ServiceWorkerDescriptor> active_service_worker, Optional<Web::HTML::WorkerScriptResponse> script_response)
{
    // Shutting down the agent drains the event queue after the agent state is released, and that can deliver a start
    // the client sent before the worker was closed. Then there's no page to run the worker in, and nobody waits for it.
    if (!m_page_host || m_was_told_to_close || m_lost_browser_connection)
        return;

    m_worker_host = make_ref_counted<WorkerHost>(move(url), type, move(name));

    bool const is_shared = agent_type == Web::HTML::AgentType::SharedWorker;
    VERIFY(is_shared || agent_type == Web::HTML::AgentType::DedicatedWorker);

    // FIXME: Add an assertion that the agent_type passed here is the same that was passed to initialize_agent()

    m_worker_host->set_on_script_ready(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr<ConnectionFromClient>()), [](auto& connection) {
        if (!connection)
            return;
        auto pending = move(connection->m_pending_transform_inits);
        for (auto& entry : pending)
            connection->run_transform_init(entry.key, move(entry.value));
    }));

    if (!script_response.has_value()) {
        m_worker_host->run(page(), move(implicit_port), outside_settings, credentials, is_shared, move(origin), move(environment_id), has_process_to_itself, unsafe_worker_creation_time, move(active_service_worker), {});
        return;
    }

    m_pending_script_controller = move(active_service_worker);
    auto body = move(script_response->body);
    read_script_body(move(body), [weak_this = make_weak_ptr<ConnectionFromClient>(), implicit_port = move(implicit_port), outside_settings = move(outside_settings), credentials, is_shared, origin = move(origin), environment_id = move(environment_id), has_process_to_itself, unsafe_worker_creation_time, response = script_response.release_value()](Optional<Core::ImmutableBytes> bytes) mutable {
        auto self = weak_this.strong_ref();
        if (!self || !self->m_page_host || self->m_was_told_to_close || self->m_lost_browser_connection)
            return;
        self->m_script_request = nullptr;
        self->m_script_body_reader = nullptr;
        if (!bytes.has_value()) {
            self->page_host().did_fail_loading_worker_script();
            return;
        }
        WorkerHost::MainScriptResponse main_script {
            .url = move(response.url),
            .status = response.status,
            .header_list = move(response.header_list),
            .body = bytes.release_value(),
        };
        self->m_worker_host->run(self->page(), move(implicit_port), outside_settings, credentials, is_shared, move(origin), move(environment_id), has_process_to_itself, unsafe_worker_creation_time, exchange(self->m_pending_script_controller, {}), move(main_script));
    });
}

void ConnectionFromClient::read_script_body(Web::HTML::WorkerScriptBody body, Function<void(Optional<Core::ImmutableBytes>)> steps)
{
    if (auto* handle = body.get_pointer<Web::HTML::NavigationResponseBodyHandle>()) {
        auto client = Web::ResourceLoader::the().request_client_for_top_level_site(handle->request_server_top_level_site);
        if (!client || !client->is_open()) {
            steps({});
            return;
        }
        m_script_request = client->adopt_request(handle->request_server_client_id, handle->request_server_request_id, Requests::RequestClient::TransferLease::No);
        if (!m_script_request) {
            steps({});
            return;
        }

        struct ScriptBody final : public RefCounted<ScriptBody> {
            ByteBuffer bytes;
            Core::ImmutableBytes file;
            Function<void(Optional<Core::ImmutableBytes>)> finish;
        };
        auto script = make_ref_counted<ScriptBody>();
        script->finish = move(steps);
        m_script_request->set_unbuffered_request_callbacks(
            [](auto, auto, auto const&, auto) { },
            [script, &request = *m_script_request](Requests::ResponseData data) {
                if (auto* slice = data.file_backed_slice()) {
                    script->file = slice->payload;
                    return;
                }
                if (!script->file.is_valid() && script->bytes.try_append(data.bytes()).is_error()) {
                    auto finish = move(script->finish);
                    request.stop();
                    finish({});
                }
            },
            [script](Core::ImmutableBytes file) {
                script->bytes.clear();
                script->file = move(file);
            },
            [script](u64 total_size, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError> error) {
                auto bytes = script->file.is_valid() ? move(script->file) : Core::ImmutableBytes::adopt(move(script->bytes));
                if (error.has_value() || bytes.size() != total_size)
                    script->finish({});
                else
                    script->finish(move(bytes));
            });
        return;
    }

    if (auto* channel = body.get_pointer<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>>()) {
        auto reader = Web::ServiceWorker::ResponseBodyReader::create(*channel, nullptr);
        if (reader.is_error()) {
            steps({});
            return;
        }
        m_script_body_reader = reader.release_value();
        Web::Fetch::Engine::read_whole_body({ m_script_body_reader->channel(), {} }, [steps = move(steps)](Web::Fetch::Engine::WholeBodyReadResult result) {
            if (auto* bytes = result.get_pointer<ByteBuffer>())
                steps(Core::ImmutableBytes::adopt(move(*bytes)));
            else
                steps({});
        });
        return;
    }

    if (auto* blob = body.get_pointer<IPC::BufferCopiedOnReceipt>()) {
        if (blob->is_valid())
            steps(Core::ImmutableBytes::adopt_anonymous_buffer(blob->buffer()));
        else
            steps({});
        return;
    }

    steps(Core::ImmutableBytes::adopt_anonymous_buffer(move(body.get<Core::AnonymousBuffer>())));
}

void ConnectionFromClient::cancel_script_body_read()
{
    if (auto request = move(m_script_request))
        request->stop();
    if (auto reader = move(m_script_body_reader))
        reader->channel()->cancel();
}

void ConnectionFromClient::start_service_worker(Web::ServiceWorker::ServiceWorkerStartRequest request, IPC::Reply<Web::ServiceWorker::RunServiceWorkerResult, Vector<String>> reply)
{
    if (!m_page_host)
        return;

    m_service_worker_host = make_ref_counted<ServiceWorkerHost>(move(request), move(reply));
    m_service_worker_host->start(page());
}

void ConnectionFromClient::connect_shared_worker(Web::HTML::TransferDataEncoder message_port, Web::HTML::SerializedEnvironmentSettingsObject outside_settings)
{
    if (!m_worker_host)
        return;
    m_worker_host->connect_shared_worker(move(message_port), move(outside_settings));
}

void ConnectionFromClient::broadcast_channel_message(Web::HTML::BroadcastChannelMessage message)
{
    Web::HTML::deliver_broadcast_channel_message_locally(move(message));
}

void ConnectionFromClient::web_lock_notice(Web::WebLocks::LockNotice notice)
{
    Web::WebLocks::deliver_lock_notice(move(notice));
}

void ConnectionFromClient::report_violation_of_environment(Web::HTML::EnvironmentId environment_id, u64 policy_index, Web::ContentSecurityPolicy::RemoteViolationDirective directive, URL::URL resource)
{
    auto settings = Web::HTML::environment_settings_object_with_id(environment_id);
    if (!settings)
        return;
    Web::ContentSecurityPolicy::report_a_violation_found_in_another_process(*settings, policy_index, directive, move(resource));
}

void ConnectionFromClient::service_worker_registration_state_changed(u64 registration_id, Web::ServiceWorker::ServiceWorkerRegistrationSlot target, Optional<Web::ServiceWorker::ServiceWorkerDescriptor> source)
{
    if (m_service_worker_host)
        m_service_worker_host->registration_state_changed(registration_id, target, source);
    Web::ServiceWorker::service_worker_registration_state_changed(registration_id, target, move(source));
}

void ConnectionFromClient::service_worker_update_found(u64 registration_id)
{
    Web::ServiceWorker::service_worker_update_found(registration_id);
}

void ConnectionFromClient::service_worker_registration_update_via_cache_changed(u64 registration_id, Web::ServiceWorker::ServiceWorkerUpdateViaCache update_via_cache)
{
    if (m_service_worker_host)
        m_service_worker_host->registration_update_via_cache_changed(registration_id, update_via_cache);
    Web::ServiceWorker::service_worker_registration_update_via_cache_changed(registration_id, update_via_cache);
}

void ConnectionFromClient::service_worker_state_changed(Web::ServiceWorker::ServiceWorkerDescriptor worker)
{
    if (m_service_worker_host)
        m_service_worker_host->service_worker_state_changed(worker);
    Web::ServiceWorker::service_worker_state_changed(move(worker));
}

void ConnectionFromClient::dispatch_service_worker_lifecycle_event(Web::ServiceWorker::ServiceWorkerLifecycleEvent event, u64 timeout_ms, IPC::Reply<bool> reply)
{
    if (m_service_worker_host)
        m_service_worker_host->dispatch_lifecycle_event(event, AK::Duration::from_milliseconds(timeout_ms), move(reply));
}

void ConnectionFromClient::request_service_worker_client_snapshots(Vector<Web::HTML::EnvironmentId> client_ids, IPC::Reply<Vector<Web::ServiceWorker::ServiceWorkerClientSnapshot>> reply)
{
    reply(Web::ServiceWorker::service_worker_client_snapshots(client_ids));
}

void ConnectionFromClient::service_worker_heartbeat(IPC::Reply<> reply)
{
    reply();
}

void ConnectionFromClient::dispatch_service_worker_message_event(Web::ServiceWorker::ServiceWorkerMessageSource source, URL::Origin origin, Web::HTML::SerializedTransferRecord message, u64 timeout_ms)
{
    if (m_service_worker_host)
        m_service_worker_host->dispatch_message_event(move(source), origin, move(message), AK::Duration::from_milliseconds(timeout_ms));
}

void ConnectionFromClient::service_worker_message_to_client(Web::HTML::EnvironmentId client_id, Web::ServiceWorker::ServiceWorkerDescriptor source, URL::Origin origin, Web::HTML::SerializedTransferRecord message)
{
    Web::ServiceWorker::service_worker_message_to_client(client_id, move(source), origin, move(message));
}

void ConnectionFromClient::service_worker_controller_changed(Web::HTML::EnvironmentId client_id, Web::ServiceWorker::ServiceWorkerDescriptor controller)
{
    // NB: The shared worker has no settings object until the main script body arrives.
    if (m_worker_host && !m_worker_host->global_scope()) {
        m_pending_script_controller = move(controller);
        return;
    }
    Web::ServiceWorker::service_worker_controller_changed(client_id, move(controller));
}

void ConnectionFromClient::connect_service_worker_fetch_channel(IPC::ChannelEnd<ServiceWorkerFetchServerEndpoint> handle, Optional<Web::HTML::EnvironmentId> client_id, Optional<Web::HTML::EnvironmentId> script_request_client_id)
{
    if (m_service_worker_host)
        m_service_worker_host->connect_fetch_channel(move(handle), move(client_id), move(script_request_client_id));
}

void ConnectionFromClient::rtc_transform_init(u64 transform_id, Web::HTML::SerializedTransferRecord options_record)
{
    if (!m_worker_host || !m_worker_host->script_has_run()) {
        // Wait for the worker script to install onrtctransform so the event is not dropped.
        m_pending_transform_inits.set(transform_id, move(options_record));
        return;
    }
    run_transform_init(transform_id, move(options_record));
}

void ConnectionFromClient::rtc_transform_teardown(u64 transform_id)
{
    m_pending_transform_inits.remove(transform_id);
    m_audio_sinks_of_transforms.remove(transform_id);

    // The worker's script may hold on to the transformer, but nothing it writes has anywhere to go anymore.
    if (auto transformer = m_transformers.take(transform_id); transformer.has_value())
        (*transformer)->set_write_encoded_data_algorithm(nullptr);
}

void ConnectionFromClient::run_transform_init(u64 transform_id, Web::HTML::SerializedTransferRecord options_record)
{
    if (!m_worker_host)
        return;
    auto global_scope = m_worker_host->global_scope();
    if (!global_scope) {
        dbgln("ConnectionFromClient::rtc_transform_init: no worker global scope yet (transform_id={})", transform_id);
        return;
    }
    auto& settings_object = Web::HTML::relevant_settings_object(*global_scope);
    Web::HTML::TemporaryExecutionContext context(settings_object, Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);

    // Spec step 8.1: deserialize serializedOptions in the worker realm.
    // Spec step 8.2: create an RTCRtpScriptTransformer with the deserialized options.
    auto transformer = Web::WebRTC::RTCRtpScriptTransformer::create(settings_object, options_record);
    if (!transformer) {
        dbgln("ConnectionFromClient::rtc_transform_init: failed to deserialize options for id={}", transform_id);
        return;
    }
    m_transformers.set(transform_id, GC::make_root(*transformer));

    auto write_encoded_data = GC::create_function(GC::Heap::the(), GC::captures(NonnullRefPtr { *m_dedicated_worker_thread_link }, transform_id), [](auto& link, auto& transform_id, ErrorOr<Web::WebRTC::EncodedFrame> written) {
        if (written.is_error()) {
            dbgln_if(WEBRTC_DEBUG, "worker: write algorithm got no frame for id={}: {}", transform_id, written.error());
            return;
        }
        dbgln_if(WEBRTC_DEBUG, "worker: write algorithm received frame id={}", transform_id);
        link->did_write_rtc_transform_encoded_frame(transform_id, written.release_value());
    });
    transformer->set_write_encoded_data_algorithm(write_encoded_data);

    // Spec step 8: queue a global task on the DOM manipulation task source so the
    // event fires on the worker's own event loop, after any pending script setup
    // (e.g. `self.onrtctransform = ...`) has had a chance to run.
    transformer->queue_a_transform_event(*global_scope);
}

void ConnectionFromClient::rtc_transform_encoded_frame(u64 transform_id, Web::WebRTC::EncodedFrame encoded_frame)
{
    auto entry = m_transformers.get(transform_id);
    if (!entry.has_value()) {
        dbgln_if(WEBRTC_DEBUG, "worker: rtc_transform_encoded_frame for unknown id={} (have {} transformers)", transform_id, m_transformers.size());
        return;
    }
    auto transformer = *entry;
    dbgln_if(WEBRTC_DEBUG, "worker: rtc_transform_encoded_frame id={} ssrc={} seq={} len={}", transform_id, encoded_frame.ssrc, encoded_frame.sequence_number, encoded_frame.payload.size());

    if (!m_worker_host || !m_worker_host->global_scope())
        return;
    Web::HTML::TemporaryExecutionContext context(Web::HTML::relevant_settings_object(*m_worker_host->global_scope()), Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);

    if (!transformer->enqueue_encoded_frame(encoded_frame))
        dbgln_if(WEBRTC_DEBUG, "rtc_transform_encoded_frame: enqueue failed for transform_id={}", transform_id);
}

void ConnectionFromClient::rtc_transform_give_audio_to(u64 transform_id, NonnullRefPtr<Web::WebRTC::TransformedAudioSink> sink)
{
    m_audio_sinks_of_transforms.set(transform_id, move(sink));
}

RefPtr<Web::WebRTC::TransformedAudioSink> ConnectionFromClient::audio_sink_of_rtc_transform(u64 transform_id)
{
    if (auto sink = m_audio_sinks_of_transforms.get(transform_id); sink.has_value())
        return *sink;
    return {};
}

Web::HTML::DedicatedWorkerGlobalScope* ConnectionFromClient::dedicated_worker_global_scope()
{
    if (!m_worker_host)
        return nullptr;
    return as_if<Web::HTML::DedicatedWorkerGlobalScope>(m_worker_host->global_scope().ptr());
}

void ConnectionFromClient::display_ticked()
{
    if (auto* global_scope = dedicated_worker_global_scope())
        global_scope->display_ticked();
}

void ConnectionFromClient::display_tick_was_refused()
{
    if (auto* global_scope = dedicated_worker_global_scope())
        global_scope->display_tick_was_refused();
}

}
