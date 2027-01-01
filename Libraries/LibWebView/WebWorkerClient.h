/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/OwnPtr.h>
#include <AK/StringView.h>
#include <AK/Types.h>
#include <AK/Utf16String.h>
#include <AK/WeakPtr.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/HSTS/ParsedHSTSPolicy.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibMediaClient/MediaServerControllerClient.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/HTML/BroadcastChannelMessage.h>
#include <LibWebCommon/HTML/WorkerAgentTypes.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/Export.h>
#include <LibWebView/IndexedDBRegistry.h>
#include <LibWebView/RequestServerSiteBindings.h>
#include <LibWebView/WebLockRegistry.h>
#include <WebContent/WebWorkerClientEndpoint.h>
#include <WebContent/WebWorkerServerEndpoint.h>

class CompositorWebContentServerEndpoint;
class ImageDecoderServerEndpoint;
class MediaServerEndpoint;
class ServiceWorkerFetchClientEndpoint;

namespace WebView {

class WEBVIEW_API WebWorkerClient final
    : public IPC::ConnectionToServer<WebWorkerClientEndpoint, WebWorkerServerEndpoint>
    , public WebWorkerClientEndpoint
    , public IndexedDBClientOwner
    , public WebLockClient {
    C_OBJECT_ABSTRACT(WebWorkerClient);

public:
    WebWorkerClient(NonnullOwnPtr<IPC::Transport>, BrowsingSession&, Web::HTML::WorkerAgentId agent_id, Web::HTML::AgentType);
    ~WebWorkerClient();

    RefPtr<BrowsingSession> session() const { return m_session.strong_ref(); }
    IsPrivate is_private() const { return m_is_private; }

    // Every dedicated worker has the agent ID 0.
    Web::HTML::WorkerAgentId agent_id() const { return m_agent_id; }
    Web::HTML::AgentType agent_type() const { return m_agent_type; }

    // What the owner of a dedicated worker calls it, which no other dedicated worker of the process has.
    Web::HTML::WorkerAgentOwnerToken owner_token() const { return m_owner_token; }
    void set_owner_token(Web::HTML::WorkerAgentOwnerToken owner_token) { m_owner_token = owner_token; }

    // The document that a dedicated worker belongs to, which for a nested worker is that of the worker that started it.
    // It is null for a dedicated worker that a shared or service worker started, and for those themselves.
    CanonicalDocument const* owner_document() const { return m_owner_document.ptr(); }
    void set_owner_document(CanonicalDocument const* document) { m_owner_document = document; }

    // The sites this worker asked for the permissions of: at most its top-level site.
    Vector<URL::Origin> const& permission_origins() const { return m_permission_origins; }
    RequestServerSiteBindings& request_server_site_bindings() { return m_request_server_site_bindings; }
    void remove_blob_url_entries();
    void rebind_named_blob_url_entry(URL::URL&);
    void release_file_system_handles();

    // The process the worker's thread runs in.
    u64 child_id() const { return m_host_child_id; }

    // The WebContent process that runs this worker on a thread.
    WebContentClient* host() const { return m_host.ptr(); }
    void set_host(WebContentClient&);

    Optional<CanonicalWorkerEnvironmentSettingsObject const&> hosted_environment(Web::HTML::EnvironmentId const& environment_id) const;

    void set_inside_settings(NonnullOwnPtr<CanonicalWorkerEnvironmentSettingsObject>);
    CanonicalWorkerEnvironmentSettingsObject const* inside_settings() const { return m_inside_settings.ptr(); }
    CanonicalWorkerEnvironmentSettingsObject* inside_settings() { return m_inside_settings.ptr(); }
    void forget_inside_settings_of_closing_worker();
    Optional<URL::Origin> const& top_level_origin() const { return m_top_level_origin; }
    bool may_read_local_files() const;
    void keep_script_blob_url_until_script_loads(BlobURLHandle handle) { m_script_blob_url = move(handle); }

    virtual void did_close_worker() override;
    virtual void did_close_shared_worker() override;
    virtual void did_set_execution_ready_flag(Optional<URL::URL> creation_url) override;
    virtual void did_finish_loading_worker_script() override;
    virtual void did_fail_loading_worker_script() override;
    virtual void did_report_outside_settings_content_security_policy_violation(u64 policy_index, String effective_directive, URL::URL resource) override;
    virtual Messages::WebWorkerClient::DidRequestCookieResponse did_request_cookie(URL::URL, HTTP::Cookie::Source) override;
    virtual Messages::WebWorkerClient::DidRequestConnectionForHostPermissionResponse did_request_connection_for_host_permission(URL::URL url) override;
    virtual Messages::WebWorkerClient::DidRequestFileSystemOperationResponse did_request_file_system_operation(Web::HTML::EnvironmentId environment_id, Web::FileSystem::Request request) override;
    virtual Messages::WebWorkerClient::DidRequestAllCookiesCookiestoreResponse did_request_all_cookies_cookiestore(Web::HTML::EnvironmentId environment_id, URL::URL url) override;
    virtual void did_set_cookie(Web::HTML::EnvironmentId environment_id, URL::URL url, HTTP::Cookie::ParsedCookie cookie) override;
    virtual Messages::WebWorkerClient::DidAddBlobUrlEntryResponse did_add_blob_url_entry(Web::HTML::EnvironmentId environment_id, Web::FileAPI::SerializedBlobURLEntry entry) override;
    virtual void did_remove_blob_url_entries(Web::HTML::EnvironmentId environment_id, Vector<Utf16String> urls) override;
    virtual Messages::WebWorkerClient::DidRequestBlobUrlEntryResponse did_request_blob_url_entry(Utf16String url, Optional<URL::BlobURLEntry::Token> token) override;
    virtual void did_request_file(ByteString path, IPC::Reply<i32, Optional<IPC::File>> reply) override;
    virtual void did_request_extension_resource(URL::URL url, ByteString method, Optional<URL::URL> url_that_redirected, ByteString web_request_type, IPC::Reply<Optional<ByteBuffer>, Vector<HTTP::Header>> reply) override;
    virtual Messages::WebWorkerClient::DidRequestPermissionSnapshotResponse did_request_permission_snapshot() override;
    virtual void request_media_server_connection(IPC::ChannelEnd<MediaServerEndpoint> client) override;
    virtual void request_image_decoder_connection(IPC::ChannelEnd<ImageDecoderServerEndpoint> client) override;
    virtual void did_release_image_decoder() override;
    virtual void request_compositor_connection(IPC::ChannelEnd<CompositorWebContentServerEndpoint> client, IPC::Reply<u64> reply) override;
    virtual void did_post_broadcast_channel_message(Web::HTML::PostedBroadcastChannelMessage) override;
    virtual void did_issue_web_lock_command(Web::WebLocks::LockCommand) override;
    virtual void send_web_lock_notice(Web::WebLocks::LockNotice) override;
    virtual void register_dedicated_worker(Web::HTML::WorkerAgentStartRequest request, IPC::ChannelEnd<WebWorkerClientEndpoint> end) override;
    virtual void did_terminate_dedicated_worker(Web::HTML::WorkerAgentOwnerToken owner_token) override;
    virtual Messages::WebWorkerClient::ConnectToIndexedDbResponse connect_to_indexed_db(Web::HTML::EnvironmentId environment_id) override;
    virtual void indexed_db_request(u64 client_id, ByteBuffer request) override;
    virtual void disconnect_from_indexed_db(u64 client_id) override;
    virtual void indexed_db_events(u64 client_id, ByteBuffer events) override;
    virtual void did_schedule_service_worker_job(Web::ServiceWorker::ServiceWorkerJobRequest, IPC::Reply<Web::ServiceWorker::ServiceWorkerJobResult> reply) override;
    virtual void did_request_service_worker_registration(Web::HTML::EnvironmentId, URL::URL client_url, IPC::Reply<Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot>> reply) override;
    virtual void did_request_service_worker_registrations(Web::HTML::EnvironmentId, IPC::Reply<Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot>> reply) override;
    virtual void did_request_service_worker_ready(Web::HTML::EnvironmentId, URL::URL creation_url, IPC::Reply<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot> reply) override;
    virtual void did_import_service_worker_script(Web::ServiceWorker::ServiceWorkerScriptResource) override;
    virtual void did_use_service_worker_script(URL::URL) override;
    virtual void did_fetch_imported_service_worker_script_from_network() override;
    virtual void did_post_message_to_service_worker(Web::ServiceWorker::ServiceWorkerClientSnapshot source, u64 service_worker_id, Web::HTML::SerializedTransferRecord message) override;
    virtual void did_post_message_to_service_worker_client(String client_id, Web::HTML::SerializedTransferRecord message) override;
    virtual void did_request_service_worker_match(Web::HTML::EnvironmentId reserved_client, URL::URL url, IPC::Reply<Optional<Web::ServiceWorker::ServiceWorkerControllerMatch>> reply) override;
    virtual void did_request_service_worker_claim(IPC::Reply<bool> reply) override;
    virtual void did_request_service_worker_client_navigation(String client_id, URL::URL url, IPC::Reply<Optional<Web::ServiceWorker::ServiceWorkerJobError>, Optional<Web::ServiceWorker::ServiceWorkerClientSnapshot>> reply) override;
    virtual void did_request_service_worker_fetch_channel(Web::HTML::EnvironmentId client_id, u64 service_worker_id, IPC::Reply<bool, Optional<IPC::ChannelEnd<ServiceWorkerFetchClientEndpoint>>> reply) override;
    virtual void did_fetch_subresource_with_service_worker(Web::HTML::EnvironmentId client_id, u64 service_worker_id) override;
    virtual void did_change_service_worker_pending_events(bool has_pending_events) override;
    virtual void did_request_navigation_preload(Web::HTML::EnvironmentId environment_id, u64 registration_id, Web::ServiceWorker::ServiceWorkerNavigationPreloadOperation operation, ByteString header_value, IPC::Reply<Optional<Web::ServiceWorker::ServiceWorkerNavigationPreloadState>> reply) override;
    virtual void did_request_cache_storage_operation(Web::HTML::EnvironmentId environment_id, Web::ServiceWorker::CacheStorageRequest request, IPC::Reply<Web::ServiceWorker::CacheStorageResult> reply) override;
    virtual void did_release_cache_objects(Web::HTML::EnvironmentId environment_id, Vector<u64> cache_ids) override;
    virtual void did_request_service_worker_clients(String client_id, bool is_get, bool include_uncontrolled, Web::Bindings::ClientType type, IPC::Reply<Vector<Web::ServiceWorker::ServiceWorkerClientSnapshot>> reply) override;
    virtual void did_call_service_worker_skip_waiting(IPC::Reply<> reply) override;

private:
    virtual void did_misbehave(StringView message_name, StringView reason) override;

    virtual void die() override;

    ServiceWorkerRegistry* service_worker_registry_of_this_service_worker(StringView message_name);

    Optional<HTTP::Cookie::PartitionContext> cookie_partition_context_for(URL::URL const&) const;

    IsPrivate m_is_private { IsPrivate::No };
    WeakPtr<BrowsingSession> m_session;
    RequestServerSiteBindings m_request_server_site_bindings;

    u64 m_host_child_id { 0 };
    WeakPtr<WebContentClient> m_host;
    Optional<u64> m_image_decoder_client_generation;
    Web::HTML::WorkerAgentId m_agent_id { 0 };
    Web::HTML::WorkerAgentOwnerToken m_owner_token { 0 };
    WeakPtr<CanonicalDocument const> m_owner_document;
    ResourceRequesterID m_resource_requester_id { next_resource_requester_id() };
    Web::HTML::AgentType m_agent_type;
    Vector<URL::Origin> m_permission_origins;

    OwnPtr<CanonicalWorkerEnvironmentSettingsObject> m_inside_settings;
    Optional<URL::Origin> m_top_level_origin;
    // Keeps the blob URL entry of the worker's script alive until the script is loaded, so that the owner can
    // revoke the URL right after constructing the worker.
    BlobURLHandle m_script_blob_url;

    // The controller connections to the MediaServer and AudioServer spawned for this worker, from its first media use
    // until it ends.
    RefPtr<MediaClient::MediaServerControllerClient> m_media_server_client;
    RefPtr<AudioServerControlClient> m_audio_server_client;
    u64 m_audio_tab_id { 0 };
};

}
