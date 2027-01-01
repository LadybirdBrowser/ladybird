/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/Rect.h>
#include <LibHTTP/Forward.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/Page/QueuedInputEvent.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>
#include <WebContent/Worker/Forward.h>

class ServiceWorkerFetchClientEndpoint;

namespace WebWorker {

class PageHost final : public Web::PageClient {
    GC_CELL(PageHost, Web::PageClient);
    GC_DECLARE_ALLOCATOR(PageHost);

public:
    static GC::Ref<PageHost> create(ConnectionFromClient& client);

    virtual ~PageHost();

    // NB: A worker has no page in the UI process, so nothing there knows this ID.
    virtual Web::PageId id() const override { return 0; }
    virtual Web::Page& page() override;
    virtual Web::Page const& page() const override;
    virtual bool is_connection_open() const override;
    virtual Gfx::Palette palette() const override;
    virtual Web::DevicePixelRect screen_rect() const override;
    virtual double zoom_level() const override;
    virtual double device_pixel_ratio() const override;
    virtual double device_pixels_per_css_pixel() const override;
    virtual Web::CSS::PreferredColorScheme preferred_color_scheme() const override;
    virtual Web::CSS::PreferredContrast preferred_contrast() const override;
    virtual Web::CSS::PreferredMotion preferred_motion() const override;
    virtual size_t screen_count() const override { return 1; }
    virtual Vector<HTTP::Cookie::Cookie> page_did_request_all_cookies_cookiestore(Web::HTML::EnvironmentId const&, URL::URL const&) override;
    virtual HTTP::Cookie::VersionedCookie page_did_request_cookie(Optional<Web::HTML::EnvironmentId> const&, URL::URL const&, HTTP::Cookie::Source) override;
    virtual void page_did_set_cookie(Optional<Web::HTML::EnvironmentId> const&, URL::URL const&, HTTP::Cookie::ParsedCookie const&, HTTP::Cookie::Source) override;
    virtual Optional<Web::Permissions::PermissionSnapshot> page_did_request_permission_snapshot(Web::HTML::EnvironmentId const& requesting_environment_id) override;
    virtual void page_did_report_worker_exception(Utf16String const& message, Utf16String const& filename, u32 lineno, u32 colno) override;
    virtual void page_did_report_violation_of_remote_client(u64 policy_index, String effective_directive, URL::URL resource) override;
    virtual void page_did_post_broadcast_channel_message(Web::HTML::PostedBroadcastChannelMessage const& message) override;
    virtual void page_did_issue_web_lock_command(Web::WebLocks::LockCommand const& command) override;
    virtual void page_did_close_shared_worker() override;
    virtual void page_did_schedule_service_worker_job(Web::ServiceWorker::ServiceWorkerJobRequest const&, Function<void(IPC::ReplyOr<Web::ServiceWorker::ServiceWorkerJobResult>)> on_reply) override;
    virtual void page_did_request_service_worker_registration(Web::HTML::EnvironmentId const&, URL::URL const& client_url, Function<void(IPC::ReplyOr<Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot>>)> on_reply) override;
    virtual void page_did_request_service_worker_registrations(Web::HTML::EnvironmentId const&, Function<void(IPC::ReplyOr<Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot>>)> on_reply) override;
    virtual void page_did_request_service_worker_ready(Web::HTML::EnvironmentId const&, URL::URL const& creation_url, Function<void(IPC::ReplyOr<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot>)> on_reply) override;
    virtual void page_did_call_service_worker_skip_waiting(Function<void()>) override;
    virtual void page_did_import_service_worker_script(Web::ServiceWorker::ServiceWorkerScriptResource const&) override;
    virtual void page_did_use_service_worker_script(URL::URL const&) override;
    virtual void page_did_fetch_imported_service_worker_script_from_network() override;
    virtual void page_did_fetch_subresource_with_service_worker(Web::HTML::EnvironmentId const& client, Web::ServiceWorker::ServiceWorkerId) override;
    virtual void page_did_post_message_to_service_worker(Web::ServiceWorker::ServiceWorkerClientSnapshot, Web::ServiceWorker::ServiceWorkerId, Web::HTML::SerializedTransferRecord) override;
    virtual void page_did_post_message_to_service_worker_client(String client_id, Web::HTML::SerializedTransferRecord) override;
    virtual void page_did_request_navigation_preload(Web::HTML::EnvironmentId const&, Web::ServiceWorker::ServiceWorkerRegistrationId, Web::ServiceWorker::ServiceWorkerNavigationPreloadOperation, ByteString header_value, Function<void(IPC::ReplyOr<Optional<Web::ServiceWorker::ServiceWorkerNavigationPreloadState>>)> on_reply) override;
    virtual void page_did_release_cache_objects(Web::HTML::EnvironmentId const&, Vector<u64> const&) override;
    virtual Web::HubWillReply page_did_request_cache_storage_operation(Web::HTML::EnvironmentId const&, Web::ServiceWorker::CacheStorageRequest const&, Function<void(IPC::ReplyOr<Web::ServiceWorker::CacheStorageResult>)> on_reply) override;
    virtual void page_did_request_service_worker_clients(String client_id, bool is_get, bool include_uncontrolled, Web::Bindings::ClientType, Function<void(IPC::ReplyOr<Vector<Web::ServiceWorker::ServiceWorkerClientSnapshot>>)> on_reply) override;
    virtual Web::HubWillReply page_did_request_service_worker_match(Web::HTML::EnvironmentId const& reserved_client, URL::URL const&, GC::Ref<GC::Function<void(Optional<Web::ServiceWorker::ServiceWorkerControllerMatch>)>> on_match) override;
    virtual void page_did_request_service_worker_claim(Function<void(IPC::ReplyOr<bool>)> on_reply) override;
    virtual void page_did_request_service_worker_client_navigation(String client_id, URL::URL url, Function<void(Optional<Web::ServiceWorker::ServiceWorkerJobError>, Optional<Web::ServiceWorker::ServiceWorkerClientSnapshot>)> on_reply) override;
    virtual void page_did_request_service_worker_fetch_channel(Web::HTML::EnvironmentId const& client, Web::ServiceWorker::ServiceWorkerId, Function<void(bool, Optional<IPC::ChannelEnd<ServiceWorkerFetchClientEndpoint>>)> on_channel) override;
    virtual void request_file(Web::FileRequest) override;
    virtual void request_extension_resource(URL::URL const&, StringView method, Optional<Web::HTML::CrossProcessId>, bool, Optional<URL::URL> const&, Optional<URL::URL> const&, StringView web_request_type, ExtensionResourceCallback) override;
    virtual Web::FileSystem::Response page_did_request_file_system_operation(Web::HTML::EnvironmentSettingsObject const&, Web::FileSystem::Request const&) override;
    virtual Optional<Web::FileAPI::AddedBlobURLEntry> page_did_add_blob_url_entry(Web::HTML::EnvironmentSettingsObject const&, Web::FileAPI::SerializedBlobURLEntry const&) override;
    virtual void page_did_remove_blob_url_entries(Web::HTML::EnvironmentSettingsObject const&, Vector<Utf16String> const& urls) override;
    virtual Optional<Web::FileAPI::SerializedBlobURLEntry> page_did_request_blob_url_entry(Utf16String const& url, Optional<URL::BlobURLEntry::Token> token) override;
    virtual RefPtr<Web::HTML::DedicatedWorkerThreadLink> start_dedicated_worker(Web::HTML::WorkerAgentStartRequest&&, Optional<Web::CompositorContextId>) override;
    virtual void did_terminate_dedicated_worker(Web::HTML::WorkerAgentOwnerToken) override;
    virtual bool supports_compositor() const override { return true; }
    virtual void ensure_compositor_host() override;
    virtual Web::Compositor::CompositorHost* compositor_host() override { return m_compositor_host.ptr(); }
    virtual Web::Compositor::CompositorHost const* compositor_host() const override { return m_compositor_host.ptr(); }
    void compositor_process_lost();
    void compositor_process_reconnected();
    virtual bool is_headless() const override { return false; }
    // NB: No input reaches a worker, so its queue stays empty.
    virtual Queue<Web::QueuedInputEvent>& input_event_queue() override { return m_input_event_queue; }
    virtual void report_finished_handling_input_event([[maybe_unused]] Web::PageId page_id, [[maybe_unused]] u64 event_id, [[maybe_unused]] Web::EventResult event_was_handled) override { }
    // NB: A worker's event loop schedules its own rendering, and nothing else here asks for a frame.
    virtual void request_frame() override { }
    virtual bool wait_for_display_tick() override;
    void did_set_execution_ready_flag(Optional<URL::URL> creation_url);
    void did_finish_loading_worker_script();
    void did_fail_loading_worker_script();
    void did_change_service_worker_pending_events(bool has_pending_events);

private:
    explicit PageHost(ConnectionFromClient&);
    virtual void visit_edges(GC::Cell::Visitor&) override;

    void setup_palette();

    ConnectionFromClient& m_client;
    OwnPtr<Web::Compositor::CompositorHost> m_compositor_host;
    GC::Ref<Web::Page> m_page;
    RefPtr<Gfx::PaletteImpl> m_palette_impl;
    Queue<Web::QueuedInputEvent> m_input_event_queue;
};

}
