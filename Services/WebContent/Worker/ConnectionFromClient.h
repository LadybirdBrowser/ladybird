/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/HashMap.h>
#include <AK/Utf16String.h>
#include <LibGC/Root.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibJS/Forward.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/Scripting/ScriptAbortHandle.h>
#include <LibWeb/IndexedDB/IndexedDBClient.h>
#include <LibWeb/Loader/FileRequest.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransformer.h>
#include <LibWebCommon/Forward.h>
#include <LibWebCommon/HTML/BroadcastChannelMessage.h>
#include <LibWebCommon/HTML/WorkerAgentTypes.h>
#include <WebContent/WebWorkerClientEndpoint.h>
#include <WebContent/WebWorkerServerEndpoint.h>
#include <WebContent/Worker/Forward.h>
#include <WebContent/Worker/PageHost.h>

namespace WebWorker {

class ConnectionFromClient final
    : public IPC::ConnectionFromClient<WebWorkerClientEndpoint, WebWorkerServerEndpoint>
    , public Web::IndexedDB::IndexedDBClient {
    C_OBJECT(ConnectionFromClient);

public:
    virtual ~ConnectionFromClient() override;

    virtual void die() override;
    virtual void did_lose_peer_during_sync_request() override;

    // Gives the agent of this thread its connections to other processes.
    void set_up_agent_services();

    // Ends the agent of this thread, in order. The connection outlives the heap, as cells in the heap use it until they
    // are gone.
    void shut_down_agent();

    virtual void close_worker() override;

    void request_file(Web::FileRequest);
    void request_extension_resource(URL::URL const&, StringView method, Optional<URL::URL> const& url_that_redirected, StringView web_request_type, Web::PageClient::ExtensionResourceCallback);

    DedicatedWorkerThreadLink* dedicated_worker_thread_link() { return m_dedicated_worker_thread_link.ptr(); }
    NonnullRefPtr<Web::HTML::ScriptAbortHandle> script_abort_handle() const { return m_script_abort_handle; }

    PageHost& page_host() { return *m_page_host; }
    PageHost const& page_host() const { return *m_page_host; }

    Web::Compositor::CompositorConnection* compositor_process_connection();

    // Asks the Browser to spawn this worker's MediaServer if it has none, and to connect a client to it.
    ErrorOr<IPC::TransportHandle> request_media_server_transport_handle();
    // Asks the Browser to connect this worker to the ImageDecoder of its process.
    ErrorOr<NonnullOwnPtr<IPC::Transport>> request_image_decoder_transport();

    void rtc_transform_init(u64 transform_id, Web::HTML::SerializedTransferRecord options_record);
    void rtc_transform_teardown(u64 transform_id);
    void rtc_transform_encoded_frame(u64 transform_id, Web::WebRTC::EncodedFrame);
    void rtc_transform_send_audio_through(u64 transform_id, NonnullRefPtr<Web::WebRTC::OutgoingAudioSender>);
    RefPtr<Web::WebRTC::OutgoingAudioSender> audio_sender_of_rtc_transform(u64 transform_id);

    void display_ticked();
    void display_tick_was_refused();

private:
    ConnectionFromClient(NonnullOwnPtr<IPC::Transport>, RefPtr<DedicatedWorkerThreadLink>);

    Web::Page& page();
    Web::Page const& page() const;

    virtual void connect_to_request_server(IPC::TransportHandle handle, int client_id, Optional<Utf16String> top_level_site) override;
    virtual void media_server_connection_ready(Optional<IPC::TransportHandle> handle) override;
    virtual void simulate_request_server_connection_loss_and_reconnect_for_testing(IPC::TransportHandle replacement_handle, int client_id, Optional<Utf16String> top_level_site) override;
    virtual void set_site_compatibility_data(JsonValue data) override;
    virtual void set_permission_snapshot(Web::Permissions::PermissionSnapshot snapshot) override;
    virtual void set_user_agent(String user_agent) override;
    virtual void set_navigator_compatibility_mode(Web::NavigatorCompatibilityMode mode) override;
    virtual void set_preferred_languages(Vector<String> preferred_languages) override;
    virtual void indexed_db_events(u64 client_id, ByteBuffer events) override;

    virtual Optional<u64> connect_to_indexed_db(Web::PageId, Web::HTML::EnvironmentId const&) override;
    virtual void indexed_db_request(u64 client_id, ReadonlyBytes request) override;
    virtual void disconnect_from_indexed_db(u64 client_id) override;
    virtual ByteBuffer inspect_indexed_db(u64, ReadonlyBytes) override { return {}; }
    virtual void start_worker(URL::URL url, Web::HTML::WorkerType type, Web::HTML::RequestCredentials credentials, String name, Web::HTML::TransferDataEncoder, Web::HTML::SerializedEnvironmentSettingsObject, Web::HTML::AgentType, URL::Origin origin, Web::HTML::EnvironmentId environment_id, bool has_process_to_itself, Optional<Web::ServiceWorker::ServiceWorkerDescriptor> active_service_worker) override;
    virtual void start_service_worker(Web::ServiceWorker::ServiceWorkerStartRequest) override;
    virtual void connect_shared_worker(Web::HTML::TransferDataEncoder, Web::HTML::SerializedEnvironmentSettingsObject) override;
    virtual void handle_file_return(i32 error, Optional<IPC::File> file, i32 request_id) override;
    virtual void handle_extension_resource_return(i32 request_id, Optional<ByteBuffer> data, Vector<HTTP::Header> response_headers) override;
    virtual void blob_url_entry_removed(Utf16String url) override;
    virtual void broadcast_channel_message(Web::HTML::BroadcastChannelMessage message) override;
    virtual void report_violation_of_environment(Web::HTML::EnvironmentId environment_id, u64 policy_index, Web::ContentSecurityPolicy::RemoteViolationDirective directive, URL::URL resource) override;
    virtual void compositor_connection_ready(IPC::TransportHandle, u64 compositor_generation) override;
    virtual void compositor_process_reconnected(u64 compositor_generation) override;
    virtual void service_worker_job_settled(u64 request_id, Web::ServiceWorker::ServiceWorkerJobResult result) override;
    virtual void service_worker_registration_lookup_finished(u64 request_id, Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot> registrations) override;
    virtual void service_worker_registration_state_changed(u64 registration_id, Web::ServiceWorker::ServiceWorkerRegistrationSlot target, Optional<Web::ServiceWorker::ServiceWorkerDescriptor> source) override;
    virtual void service_worker_state_changed(Web::ServiceWorker::ServiceWorkerDescriptor worker) override;
    virtual void service_worker_update_found(u64 registration_id) override;
    virtual void service_worker_registration_update_via_cache_changed(u64 registration_id, Web::ServiceWorker::ServiceWorkerUpdateViaCache update_via_cache) override;
    virtual void service_worker_ready(u64 request_id, Web::ServiceWorker::ServiceWorkerRegistrationSnapshot registration) override;
    virtual void dispatch_service_worker_lifecycle_event(Web::ServiceWorker::ServiceWorkerLifecycleEvent event, u64 timeout_ms) override;
    virtual void service_worker_skip_waiting_finished(u64 request_id) override;
    virtual void service_worker_heartbeat(u64 heartbeat_id) override;
    virtual void navigation_preload_settled(u64 request_id, Optional<Web::ServiceWorker::ServiceWorkerNavigationPreloadState> state) override;
    virtual void cache_storage_operation_finished(u64 request_id, Web::ServiceWorker::CacheStorageResult result) override;
    virtual void request_service_worker_client_snapshots(u64 gather_id, Vector<Web::HTML::EnvironmentId> client_ids) override;
    virtual void service_worker_clients_matched(u64 request_id, Vector<Web::ServiceWorker::ServiceWorkerClientSnapshot> clients) override;
    virtual void dispatch_service_worker_message_event(Web::ServiceWorker::ServiceWorkerMessageSource source, URL::Origin origin, Web::HTML::SerializedTransferRecord message, u64 timeout_ms) override;
    virtual void service_worker_message_to_client(Web::HTML::EnvironmentId client_id, Web::ServiceWorker::ServiceWorkerDescriptor source, URL::Origin origin, Web::HTML::SerializedTransferRecord message) override;
    virtual void service_worker_match_finished(u64 request_id, Optional<Web::ServiceWorker::ServiceWorkerControllerMatch> match) override;
    virtual void service_worker_controller_changed(Web::HTML::EnvironmentId client_id, Web::ServiceWorker::ServiceWorkerDescriptor controller) override;
    virtual void service_worker_claim_finished(u64 request_id, bool succeeded) override;
    virtual void service_worker_client_navigated(u64 request_id, Optional<Web::ServiceWorker::ServiceWorkerJobError> error, Optional<Web::ServiceWorker::ServiceWorkerClientSnapshot> client) override;
    virtual void service_worker_fetch_channel_ready(u64 request_id, bool should_skip_fetch_events, Optional<IPC::TransportHandle> handle) override;
    virtual void connect_service_worker_fetch_channel(IPC::TransportHandle handle, Optional<Web::HTML::EnvironmentId> client_id, Optional<Web::HTML::EnvironmentId> script_request_client_id) override;

    GC::Root<PageHost> m_page_host;

    void connect_to_compositor();

    RefPtr<Web::Compositor::CompositorConnection> m_compositor_connection;
    bool m_did_ask_for_compositor_connection { false };
    u64 m_compositor_generation { 0 };

    // FIXME: Route console messages to the Browser UI using a ConsoleClient

    HashMap<int, Web::FileRequest> m_requested_files {};
    HashMap<int, Web::PageClient::ExtensionResourceCallback> m_requested_extension_resources {};
    int last_id { 0 };

    RefPtr<DedicatedWorkerThreadLink> m_dedicated_worker_thread_link;
    HashMap<u64, GC::Root<Web::WebRTC::RTCRtpScriptTransformer>> m_transformers;
    HashMap<u64, Web::HTML::SerializedTransferRecord> m_pending_transform_inits;
    HashMap<u64, NonnullRefPtr<Web::WebRTC::OutgoingAudioSender>> m_audio_senders_of_transforms;

    void run_transform_init(u64 transform_id, Web::HTML::SerializedTransferRecord options_record);
    Web::HTML::DedicatedWorkerGlobalScope* dedicated_worker_global_scope();
    void begin_closing();
    void release_agent_state();
    void finish_shutdown();

    RefPtr<WorkerHost> m_worker_host;
    RefPtr<ServiceWorkerHost> m_service_worker_host;
    Function<void()> m_request_server_died_callback_for_testing;
    bool m_shutdown_finished { false };
    bool m_was_told_to_close { false };
    bool m_lost_browser_connection { false };
    NonnullRefPtr<Web::HTML::ScriptAbortHandle> m_script_abort_handle;
};

}
