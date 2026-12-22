/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <LibCore/EventLoop.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibGC/Function.h>
#include <LibImageDecoderClient/Client.h>
#include <LibRequests/RequestClient.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/WrapperWorld.h>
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
#include <LibWeb/PermissionsAPI/PermissionStore.h>
#include <LibWeb/Platform/FontPlugin.h>
#include <LibWeb/Platform/ImageCodecPlugin.h>
#include <LibWeb/Platform/RemoteImageCodecPlugin.h>
#include <LibWeb/ServiceWorker/CacheStorage.h>
#include <LibWeb/ServiceWorker/HandleFetch.h>
#include <LibWeb/ServiceWorker/ServiceWorkerContainer.h>
#include <LibWeb/WebRTC/OutgoingAudioSender.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransformer.h>
#include <LibWeb/WebRTC/RTCTransformEvent.h>
#include <WebContent/Worker/ConnectionFromClient.h>
#include <WebContent/Worker/DedicatedWorkerThreadLink.h>
#include <WebContent/Worker/PageHost.h>
#include <WebContent/Worker/ServiceWorkerHost.h>
#include <WebContent/Worker/WorkerHost.h>
#include <WebContent/Worker/WorkerThread.h>

namespace WebWorker {

void ConnectionFromClient::connect_to_request_server(IPC::TransportHandle handle, int client_id, Optional<Utf16String> top_level_site)
{
    // NB: Without a client a fetch fails as a network error, and without a loader it would take the whole process down.
    if (!Web::ResourceLoader::is_initialized())
        Web::ResourceLoader::initialize(GC::Heap::the());

    auto connect = [&] -> ErrorOr<void> {
        auto transport = TRY(handle.create_transport());
        // Querying the client ID runs the event loop and could dispatch a request before the client is ready.
        auto request_client = TRY(try_make_ref_counted<Requests::RequestClient>(move(transport), client_id));
        Web::ResourceLoader::the().set_client(top_level_site, move(request_client));
        return {};
    };
    if (auto result = connect(); result.is_error())
        dbgln("Failed to connect to resource loader: {}", result.error());

    // A real connection loss defers this callback. Exercise the case where the replacement connection arrives before
    // that deferred callback runs.
    if (auto request_server_died_callback = move(m_request_server_died_callback_for_testing))
        request_server_died_callback();
}

void ConnectionFromClient::simulate_request_server_connection_loss_and_reconnect_for_testing(IPC::TransportHandle replacement_handle, int client_id, Optional<Utf16String> top_level_site)
{
    if (auto disconnected_client = Web::ResourceLoader::the().take_client_for_testing(top_level_site))
        m_request_server_died_callback_for_testing = move(disconnected_client->on_request_server_died);

    connect_to_request_server(move(replacement_handle), client_id, move(top_level_site));
}

ErrorOr<IPC::TransportHandle> ConnectionFromClient::request_media_server_transport_handle()
{
    async_request_media_server_connection();
    auto answer = wait_for_specific_endpoint_message<Messages::WebWorkerServer::MediaServerConnectionReady>(MayCancel::Yes);
    if (!answer || !answer->handle().has_value())
        return Error::from_string_literal("The Browser did not connect a media server");
    return answer->take_handle().release_value();
}

void ConnectionFromClient::media_server_connection_ready(Optional<IPC::TransportHandle>)
{
    dbgln("The Browser connected a media server that nothing is waiting for");
}

ErrorOr<NonnullOwnPtr<IPC::Transport>> ConnectionFromClient::request_image_decoder_transport()
{
    auto response = send_sync_but_allow_failure<Messages::WebWorkerClient::RequestImageDecoderConnection>();
    if (!response || !response->handle().has_value())
        return Error::from_string_literal("The Browser did not connect an image decoder");
    return response->take_handle()->create_transport();
}

void ConnectionFromClient::connect_to_compositor()
{
    // NB: This process may host a page too, so a worker without a compositor goes on without one.
    async_request_compositor_connection();
    auto response = wait_for_specific_endpoint_message<Messages::WebWorkerServer::CompositorConnectionReady>(MayCancel::Yes);
    if (!response)
        return;
    auto previous_generation = exchange(m_compositor_generation, response->compositor_generation());
    auto transport_or_error = response->take_handle().create_transport();
    if (transport_or_error.is_error()) {
        if (previous_generation != m_compositor_generation)
            m_did_ask_for_compositor_connection = false;
        dbgln("Failed to connect to the compositor: {}", transport_or_error.error());
        return;
    }
    m_compositor_connection = adopt_ref(*new Web::Compositor::CompositorConnection(transport_or_error.release_value()));
    m_compositor_connection->on_compositor_lost = [this] {
        m_page_host->compositor_process_lost();
    };
}

void ConnectionFromClient::compositor_connection_ready(IPC::TransportHandle, u64)
{
    dbgln("The Browser connected a compositor that nothing is waiting for");
}

void ConnectionFromClient::compositor_process_reconnected(u64 compositor_generation)
{
    if (!m_did_ask_for_compositor_connection || m_compositor_generation >= compositor_generation)
        return;
    // NB: The connection to the Compositor that went away may not have noticed yet, and must not later tell the page
    //     of a loss that this already did.
    if (m_compositor_connection)
        m_compositor_connection->on_compositor_lost = nullptr;
    m_page_host->compositor_process_lost();
    m_compositor_connection = nullptr;
    m_did_ask_for_compositor_connection = false;
    m_page_host->compositor_process_reconnected();
}

Web::Compositor::CompositorConnection* ConnectionFromClient::compositor_process_connection()
{
    // NB: Few workers ever draw, so a worker connects when it first has something for the compositor. It asks once for
    //     each Compositor process.
    if (!exchange(m_did_ask_for_compositor_connection, true))
        connect_to_compositor();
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
    Web::PermissionsAPI::PermissionStore::the().apply_snapshot(move(snapshot));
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
    if (m_worker_host) {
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

    MediaClient::Client::set_transport_factory([this] {
        return request_media_server_transport_handle();
    });

    // Many workers never decode an image, so the Browser connects this one to a decoder when it first has one to decode.
    Web::Platform::ImageCodecPlugin::install(*new Web::Platform::RemoteImageCodecPlugin(
        [this] -> ErrorOr<NonnullRefPtr<ImageDecoderClient::Client>> {
            return try_make_ref_counted<ImageDecoderClient::Client>(TRY(request_image_decoder_transport()));
        },
        [this] { async_did_release_image_decoder(); }));
}

void ConnectionFromClient::shut_down_agent()
{
    release_agent_state();
    MediaClient::Client::set_transport_factory(nullptr);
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

    if (m_worker_host)
        m_worker_host->run_closing_steps();
    m_worker_host = nullptr;
    if (m_service_worker_host)
        m_service_worker_host->run_closing_steps();
    m_service_worker_host = nullptr;

    m_transformers.clear();
    m_pending_transform_inits.clear();
    m_requested_files.clear();
    // NB: The callbacks of extension file reads still pending hold roots in the heap, which goes away next.
    m_requested_extension_resources.clear();
    m_request_server_died_callback_for_testing = nullptr;
    if (m_compositor_connection)
        m_compositor_connection->on_compositor_lost = nullptr;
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
    auto request_id = ++last_id;

    auto path = request.path();
    m_requested_files.set(request_id, move(request));
    async_did_request_file(path, request_id);
}

void ConnectionFromClient::request_extension_resource(URL::URL const& url, StringView method, Optional<URL::URL> const& url_that_redirected, StringView web_request_type, Web::PageClient::ExtensionResourceCallback on_complete)
{
    auto request_id = ++last_id;
    m_requested_extension_resources.set(request_id, move(on_complete));
    async_did_request_extension_resource(url, method, url_that_redirected, web_request_type, request_id);
}

void ConnectionFromClient::handle_extension_resource_return(i32 request_id, Optional<ByteBuffer> data, Vector<HTTP::Header> response_headers)
{
    // NB: The read is no longer pending once the agent shuts down.
    auto on_complete = m_requested_extension_resources.take(request_id);
    if (!on_complete.has_value())
        return;
    (*on_complete)(move(data), move(response_headers));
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
        struct [[gnu::packed]] Header {
            u32 endpoint_magic;
            i32 message_id;
        };
        if (!message.is_empty()) {
            if (message.size() < sizeof(Header))
                return;
            auto const& header = *reinterpret_cast<Header const*>(message.data());
            if (header.endpoint_magic != WebWorkerServerEndpoint::static_magic() || header.message_id != Messages::WebWorkerServer::CloseWorker::static_message_id())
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

void ConnectionFromClient::start_worker(URL::URL url, Web::HTML::WorkerType type, Web::HTML::RequestCredentials credentials, String name, Web::HTML::TransferDataEncoder implicit_port, Web::HTML::SerializedEnvironmentSettingsObject outside_settings, Web::HTML::AgentType agent_type, URL::Origin origin, Web::HTML::EnvironmentId environment_id, bool has_process_to_itself, Optional<Web::ServiceWorker::ServiceWorkerDescriptor> active_service_worker)
{
    // Shutting down the agent drains the event queue after the agent state is released, and that can deliver a start
    // the client sent before the worker was closed. Then there's no page to run the worker in, and nobody waits for it.
    if (!m_page_host)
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

    m_worker_host->run(page(), move(implicit_port), outside_settings, credentials, is_shared, move(origin), move(environment_id), has_process_to_itself, move(active_service_worker));
}

void ConnectionFromClient::start_service_worker(Web::ServiceWorker::ServiceWorkerStartRequest request)
{
    if (!m_page_host)
        return;

    m_service_worker_host = make_ref_counted<ServiceWorkerHost>(move(request));
    m_service_worker_host->start(page());
}

void ConnectionFromClient::connect_shared_worker(Web::HTML::TransferDataEncoder message_port, Web::HTML::SerializedEnvironmentSettingsObject outside_settings)
{
    if (!m_worker_host)
        return;
    m_worker_host->connect_shared_worker(move(message_port), move(outside_settings));
}

void ConnectionFromClient::handle_file_return(i32 error, Optional<IPC::File> file, i32 request_id)
{
    auto file_request = m_requested_files.take(request_id);

    VERIFY(file_request.has_value());
    VERIFY(file_request.value().on_file_request_finish);

    file_request.value().on_file_request_finish(error != 0 ? Error::from_errno(error) : ErrorOr<Core::Handle> { file->take_handle() });
}

void ConnectionFromClient::broadcast_channel_message(Web::HTML::BroadcastChannelMessage message)
{
    Web::HTML::deliver_broadcast_channel_message_locally(move(message));
}

void ConnectionFromClient::report_violation_of_environment(Web::HTML::EnvironmentId environment_id, u64 policy_index, Web::ContentSecurityPolicy::RemoteViolationDirective directive, URL::URL resource)
{
    auto settings = Web::HTML::environment_settings_object_with_id(environment_id);
    if (!settings)
        return;
    Web::ContentSecurityPolicy::report_a_violation_found_in_another_process(*settings, policy_index, directive, move(resource));
}

void ConnectionFromClient::service_worker_job_settled(u64 request_id, Web::ServiceWorker::ServiceWorkerJobResult result)
{
    Web::ServiceWorker::service_worker_job_settled(request_id, move(result));
}

void ConnectionFromClient::service_worker_registration_lookup_finished(u64 request_id, Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot> registrations)
{
    Web::ServiceWorker::service_worker_registration_lookup_finished(request_id, move(registrations));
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

void ConnectionFromClient::service_worker_ready(u64 request_id, Web::ServiceWorker::ServiceWorkerRegistrationSnapshot registration)
{
    Web::ServiceWorker::service_worker_ready(request_id, move(registration));
}

void ConnectionFromClient::service_worker_state_changed(Web::ServiceWorker::ServiceWorkerDescriptor worker)
{
    if (m_service_worker_host)
        m_service_worker_host->service_worker_state_changed(worker);
    Web::ServiceWorker::service_worker_state_changed(move(worker));
}

void ConnectionFromClient::dispatch_service_worker_lifecycle_event(Web::ServiceWorker::ServiceWorkerLifecycleEvent event, u64 timeout_ms)
{
    if (m_service_worker_host)
        m_service_worker_host->dispatch_lifecycle_event(event, AK::Duration::from_milliseconds(timeout_ms));
}

void ConnectionFromClient::service_worker_skip_waiting_finished(u64 request_id)
{
    if (m_service_worker_host)
        m_service_worker_host->skip_waiting_finished(request_id);
}

void ConnectionFromClient::navigation_preload_settled(u64 request_id, Optional<Web::ServiceWorker::ServiceWorkerNavigationPreloadState> state)
{
    Web::ServiceWorker::navigation_preload_settled(request_id, state);
}

void ConnectionFromClient::cache_storage_operation_finished(u64 request_id, Web::ServiceWorker::CacheStorageResult result)
{
    Web::ServiceWorker::cache_storage_operation_finished(request_id, move(result));
}

void ConnectionFromClient::request_service_worker_client_snapshots(u64 gather_id, Vector<Web::HTML::EnvironmentId> client_ids)
{
    async_did_provide_service_worker_client_snapshots(gather_id, Web::ServiceWorker::service_worker_client_snapshots(client_ids));
}

void ConnectionFromClient::service_worker_clients_matched(u64 request_id, Vector<Web::ServiceWorker::ServiceWorkerClientSnapshot> clients)
{
    Web::ServiceWorker::service_worker_clients_matched(request_id, clients);
}

void ConnectionFromClient::service_worker_heartbeat(u64 heartbeat_id)
{
    async_did_respond_to_service_worker_heartbeat(heartbeat_id);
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

void ConnectionFromClient::service_worker_match_finished(u64 request_id, Optional<Web::ServiceWorker::ServiceWorkerControllerMatch> match)
{
    Web::ServiceWorker::service_worker_match_finished(request_id, move(match));
}

void ConnectionFromClient::service_worker_controller_changed(Web::HTML::EnvironmentId client_id, Web::ServiceWorker::ServiceWorkerDescriptor controller)
{
    Web::ServiceWorker::service_worker_controller_changed(client_id, move(controller));
}

void ConnectionFromClient::service_worker_claim_finished(u64 request_id, bool succeeded)
{
    Web::ServiceWorker::service_worker_claim_finished(request_id, succeeded);
}

void ConnectionFromClient::service_worker_client_navigated(u64 request_id, Optional<Web::ServiceWorker::ServiceWorkerJobError> error, Optional<Web::ServiceWorker::ServiceWorkerClientSnapshot> client)
{
    Web::ServiceWorker::service_worker_client_navigated(request_id, error, client);
}

void ConnectionFromClient::service_worker_fetch_channel_ready(u64 request_id, bool should_skip_fetch_events, Optional<IPC::TransportHandle> handle)
{
    Web::ServiceWorker::service_worker_fetch_channel_ready(request_id, should_skip_fetch_events, move(handle));
}

void ConnectionFromClient::connect_service_worker_fetch_channel(IPC::TransportHandle handle, Optional<Web::HTML::EnvironmentId> client_id, Optional<Web::HTML::EnvironmentId> script_request_client_id)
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
    m_audio_senders_of_transforms.remove(transform_id);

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
    Web::HTML::queue_global_task(Web::HTML::Task::Source::DOMManipulation, settings_object,
        GC::create_function(GC::Heap::the(), GC::captures(global_scope, GC::Ref { *transformer }), [](auto& global_scope, auto& transformer) {
            auto& settings_object = Web::HTML::relevant_settings_object(*global_scope);
            Web::HTML::TemporaryExecutionContext context(settings_object, Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);
            global_scope->dispatch_event(Web::WebRTC::create_rtc_transform_event(settings_object, transformer));
        }));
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

void ConnectionFromClient::rtc_transform_send_audio_through(u64 transform_id, NonnullRefPtr<Web::WebRTC::OutgoingAudioSender> sender)
{
    m_audio_senders_of_transforms.set(transform_id, move(sender));
}

RefPtr<Web::WebRTC::OutgoingAudioSender> ConnectionFromClient::audio_sender_of_rtc_transform(u64 transform_id)
{
    if (auto sender = m_audio_senders_of_transforms.get(transform_id); sender.has_value())
        return *sender;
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
