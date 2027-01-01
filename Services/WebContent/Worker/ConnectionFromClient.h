/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/HashMap.h>
#include <AK/Utf16String.h>
#include <LibCompositing/ConnectionLosses.h>
#include <LibFetch/ServiceWorker/ResponseBodyReader.h>
#include <LibGC/Root.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibIPC/ReplyScope.h>
#include <LibJS/Forward.h>
#include <LibRequests/Forward.h>
#include <LibWeb/Compositor/CompositorConnection.h>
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

class RequestClientEndpoint;
class ServiceWorkerFetchServerEndpoint;

namespace WebWorker {

class ConnectionFromClient final
    : public IPC::ConnectionFromClient<WebWorkerClientEndpoint, WebWorkerServerEndpoint>
    , public Web::IndexedDB::IndexedDBClient
    , public Web::Compositor::CompositorConnectionClient {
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

    IPC::ReplyScope& agent_requests() { return m_agent_requests; }
    PageHost& page_host() { return *m_page_host; }
    PageHost const& page_host() const { return *m_page_host; }

    Web::Compositor::CompositorConnection* compositor_process_connection();

    void rtc_transform_init(u64 transform_id, Web::HTML::SerializedTransferRecord options_record);
    void rtc_transform_teardown(u64 transform_id);
    void rtc_transform_encoded_frame(u64 transform_id, Web::WebRTC::EncodedFrame);
    void rtc_transform_give_audio_to(u64 transform_id, NonnullRefPtr<Web::WebRTC::TransformedAudioSink>);
    RefPtr<Web::WebRTC::TransformedAudioSink> audio_sink_of_rtc_transform(u64 transform_id);

    void display_ticked();
    void display_tick_was_refused();

private:
    ConnectionFromClient(NonnullOwnPtr<IPC::Transport>, RefPtr<DedicatedWorkerThreadLink>);

    Web::Page& page();
    Web::Page const& page() const;

    virtual void connect_to_request_server(IPC::ChannelEnd<RequestClientEndpoint> end, int client_id, Optional<Utf16String> top_level_site) override;
    RefPtr<Requests::RequestClient> connect_for_host_permission(URL::URL const&);
    virtual void simulate_request_server_connection_loss_and_reconnect_for_testing(IPC::ChannelEnd<RequestClientEndpoint> replacement_end, int client_id, Optional<Utf16String> top_level_site) override;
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
    virtual void start_worker(URL::URL url, Web::HTML::WorkerType type, Web::HTML::RequestCredentials credentials, String name, Web::HTML::TransferDataEncoder, Web::HTML::SerializedEnvironmentSettingsObject, Web::HTML::AgentType, URL::Origin origin, Web::HTML::EnvironmentId environment_id, bool has_process_to_itself, Web::HighResolutionTime::DOMHighResTimeStamp unsafe_worker_creation_time, Optional<Web::ServiceWorker::ServiceWorkerDescriptor> active_service_worker, Optional<Web::HTML::WorkerScriptResponse> script_response) override;
    virtual void start_service_worker(Web::ServiceWorker::ServiceWorkerStartRequest, IPC::Reply<Web::ServiceWorker::RunServiceWorkerResult, Vector<String>>) override;
    virtual void connect_shared_worker(Web::HTML::TransferDataEncoder, Web::HTML::SerializedEnvironmentSettingsObject) override;
    virtual void blob_url_entry_removed(Utf16String url) override;
    virtual void broadcast_channel_message(Web::HTML::BroadcastChannelMessage message) override;
    virtual void web_lock_notice(Web::WebLocks::LockNotice notice) override;
    virtual void report_violation_of_environment(Web::HTML::EnvironmentId environment_id, u64 policy_index, Web::ContentSecurityPolicy::RemoteViolationDirective directive, URL::URL resource) override;
    virtual void compositor_process_reconnected(u64 compositor_generation) override;
    virtual void compositor_was_lost() override;
    virtual void service_worker_registration_state_changed(u64 registration_id, Web::ServiceWorker::ServiceWorkerRegistrationSlot target, Optional<Web::ServiceWorker::ServiceWorkerDescriptor> source) override;
    virtual void service_worker_state_changed(Web::ServiceWorker::ServiceWorkerDescriptor worker) override;
    virtual void service_worker_update_found(u64 registration_id) override;
    virtual void service_worker_registration_update_via_cache_changed(u64 registration_id, Web::ServiceWorker::ServiceWorkerUpdateViaCache update_via_cache) override;
    virtual void dispatch_service_worker_lifecycle_event(Web::ServiceWorker::ServiceWorkerLifecycleEvent event, u64 timeout_ms, IPC::Reply<bool> reply) override;
    virtual void service_worker_heartbeat(IPC::Reply<> reply) override;
    virtual void request_service_worker_client_snapshots(Vector<Web::HTML::EnvironmentId> client_ids, IPC::Reply<Vector<Web::ServiceWorker::ServiceWorkerClientSnapshot>> reply) override;
    virtual void dispatch_service_worker_message_event(Web::ServiceWorker::ServiceWorkerMessageSource source, URL::Origin origin, Web::HTML::SerializedTransferRecord message, u64 timeout_ms) override;
    virtual void service_worker_message_to_client(Web::HTML::EnvironmentId client_id, Web::ServiceWorker::ServiceWorkerDescriptor source, URL::Origin origin, Web::HTML::SerializedTransferRecord message) override;
    virtual void service_worker_controller_changed(Web::HTML::EnvironmentId client_id, Web::ServiceWorker::ServiceWorkerDescriptor controller) override;
    virtual void connect_service_worker_fetch_channel(IPC::ChannelEnd<ServiceWorkerFetchServerEndpoint> handle, Optional<Web::HTML::EnvironmentId> client_id, Optional<Web::HTML::EnvironmentId> script_request_client_id) override;

    GC::Root<PageHost> m_page_host;
    IPC::ReplyScope m_agent_requests;

    enum class ReplacesLostConnection : u8 {
        No,
        Yes,
    };
    void connect_to_compositor(ReplacesLostConnection);
    bool take_up_compositor_connection(IPC::ChannelEnd<CompositorWebContentClientEndpoint> const&);

    RefPtr<Web::Compositor::CompositorConnection> m_compositor_connection;
    Compositing::ConnectionLosses m_compositor_connection_losses;
    bool m_did_ask_for_compositor_connection { false };
    u64 m_last_compositor_connection_request { 0 };
    // Empty while the browser has yet to say which Compositor gets the channel.
    Optional<u64> m_compositor_generation;

    // FIXME: Route console messages to the Browser UI using a ConsoleClient

    RefPtr<DedicatedWorkerThreadLink> m_dedicated_worker_thread_link;
    HashMap<u64, GC::Root<Web::WebRTC::RTCRtpScriptTransformer>> m_transformers;
    HashMap<u64, Web::HTML::SerializedTransferRecord> m_pending_transform_inits;
    HashMap<u64, NonnullRefPtr<Web::WebRTC::TransformedAudioSink>> m_audio_sinks_of_transforms;

    void run_transform_init(u64 transform_id, Web::HTML::SerializedTransferRecord options_record);
    Web::HTML::DedicatedWorkerGlobalScope* dedicated_worker_global_scope();
    void begin_closing();
    void cancel_script_body_read();
    void read_script_body(Web::HTML::WorkerScriptBody, Function<void(Optional<Core::ImmutableBytes>)>);
    void release_agent_state();
    void finish_shutdown();

    RefPtr<WorkerHost> m_worker_host;
    Optional<Web::ServiceWorker::ServiceWorkerDescriptor> m_pending_script_controller;
    RefPtr<Requests::Request> m_script_request;
    RefPtr<Web::ServiceWorker::ResponseBodyReader> m_script_body_reader;
    RefPtr<ServiceWorkerHost> m_service_worker_host;
    Function<void()> m_request_server_died_callback_for_testing;
    bool m_shutdown_finished { false };
    bool m_was_told_to_close { false };
    bool m_lost_browser_connection { false };
    NonnullRefPtr<Web::HTML::ScriptAbortHandle> m_script_abort_handle;
};

}
