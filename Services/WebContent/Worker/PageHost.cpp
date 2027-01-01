/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibGC/Heap.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWebCommon/HTML/WorkerAgentTypes.h>
#include <WebContent/Worker/ConnectionFromClient.h>
#include <WebContent/Worker/DedicatedWorkerThreadLink.h>
#include <WebContent/Worker/PageHost.h>
#include <WebContent/Worker/WebWorkerCompositorHost.h>
#include <WebContent/Worker/WorkerThread.h>

namespace WebWorker {

GC_DEFINE_ALLOCATOR(PageHost);

GC::Ref<PageHost> PageHost::create(ConnectionFromClient& client)
{
    return GC::Heap::the().allocate<PageHost>(client);
}

PageHost::~PageHost() = default;

Web::Page& PageHost::page()
{
    return *m_page;
}

Web::Page const& PageHost::page() const
{
    return *m_page;
}

Gfx::Palette PageHost::palette() const
{
    return Gfx::Palette(*m_palette_impl);
}

void PageHost::setup_palette()
{
    // FIXME: We don't actually need a palette :thonk:
    auto buffer_or_error = Core::AnonymousBuffer::create_with_size(sizeof(Gfx::SystemTheme));
    VERIFY(!buffer_or_error.is_error());
    auto buffer = buffer_or_error.release_value();
    auto* theme = buffer.data<Gfx::SystemTheme>();
    theme->color[to_underlying(Gfx::ColorRole::Window)] = Color(Color::Magenta).value();
    m_palette_impl = Gfx::PaletteImpl::create_with_anonymous_buffer(buffer);
}

bool PageHost::is_connection_open() const
{
    return m_client.is_open();
}

Web::DevicePixelRect PageHost::screen_rect() const
{
    return {};
}

double PageHost::zoom_level() const
{
    return 1.0;
}

double PageHost::device_pixel_ratio() const
{
    return 1.0;
}

double PageHost::device_pixels_per_css_pixel() const
{
    return 1.0;
}

Web::CSS::PreferredColorScheme PageHost::preferred_color_scheme() const
{
    return Web::CSS::PreferredColorScheme::Auto;
}

Web::CSS::PreferredContrast PageHost::preferred_contrast() const
{
    return Web::CSS::PreferredContrast::Auto;
}

Web::CSS::PreferredMotion PageHost::preferred_motion() const
{
    return Web::CSS::PreferredMotion::Auto;
}

// NB: A worker's connection stands for its one environment.
Optional<Web::Permissions::PermissionSnapshot> PageHost::page_did_request_permission_snapshot(Web::HTML::EnvironmentId const&)
{
    auto response = m_client.send_sync_but_allow_failure<Messages::WebWorkerClient::DidRequestPermissionSnapshot>();
    if (!response)
        return {};
    return response->take_snapshot();
}

// NB: The sync requests below fail once the worker is terminated or loses its connection, and the empty answers they
//     fall back to grant nothing.
Vector<HTTP::Cookie::Cookie> PageHost::page_did_request_all_cookies_cookiestore(Web::HTML::EnvironmentId const& environment_id, URL::URL const& url)
{
    auto response = m_client.send_sync_but_allow_failure<Messages::WebWorkerClient::DidRequestAllCookiesCookiestore>(environment_id, url);
    if (!response)
        return {};
    return response->take_cookies();
}

HTTP::Cookie::VersionedCookie PageHost::page_did_request_cookie(Optional<Web::HTML::EnvironmentId> const&, URL::URL const& url, HTTP::Cookie::Source source)
{
    auto response = m_client.send_sync_but_allow_failure<Messages::WebWorkerClient::DidRequestCookie>(url, source);
    if (!response)
        return {};
    return response->take_cookie();
}

void PageHost::page_did_set_cookie(Optional<Web::HTML::EnvironmentId> const& environment_id, URL::URL const& url, HTTP::Cookie::ParsedCookie const& cookie, HTTP::Cookie::Source source)
{
    if (!environment_id.has_value() || source != HTTP::Cookie::Source::NonHttp)
        return;
    // The Hub stores the cookie before replying, so a request made after the set observes it.
    (void)m_client.send_sync_but_allow_failure<Messages::WebWorkerClient::DidSetCookie>(*environment_id, url, cookie);
}

void PageHost::page_did_report_worker_exception(Utf16String const& message, Utf16String const& filename, u32 lineno, u32 colno)
{
    if (auto* link = m_client.dedicated_worker_thread_link())
        link->report_exception_to_owner(message, filename, lineno, colno);
}

// NB: The worker's only client another process hosts is outside settings, whose violations its owner reports.
void PageHost::page_did_report_violation_of_remote_client(u64 policy_index, String effective_directive, URL::URL resource)
{
    if (auto* link = m_client.dedicated_worker_thread_link()) {
        link->report_content_security_policy_violation_to_owner(policy_index, move(effective_directive), resource);
        return;
    }
    m_client.async_did_report_outside_settings_content_security_policy_violation(policy_index, effective_directive, resource);
}

void PageHost::page_did_post_broadcast_channel_message(Web::HTML::PostedBroadcastChannelMessage const& message)
{
    m_client.async_did_post_broadcast_channel_message(message);
}

void PageHost::page_did_issue_web_lock_command(Web::WebLocks::LockCommand const& command)
{
    m_client.async_did_issue_web_lock_command(command);
}

void PageHost::page_did_close_shared_worker()
{
    (void)m_client.send_sync_but_allow_failure<Messages::WebWorkerClient::DidCloseSharedWorker>();
}

void PageHost::page_did_schedule_service_worker_job(Web::ServiceWorker::ServiceWorkerJobRequest const& request, Function<void(IPC::ReplyOr<Web::ServiceWorker::ServiceWorkerJobResult>)> on_reply)
{
    m_client.async_did_schedule_service_worker_job(request, m_client.agent_requests().track(move(on_reply)));
}

void PageHost::page_did_request_service_worker_registration(Web::HTML::EnvironmentId const& environment_id, URL::URL const& client_url, Function<void(IPC::ReplyOr<Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot>>)> on_reply)
{
    m_client.async_did_request_service_worker_registration(environment_id, client_url, m_client.agent_requests().track(move(on_reply)));
}

void PageHost::page_did_request_service_worker_registrations(Web::HTML::EnvironmentId const& environment_id, Function<void(IPC::ReplyOr<Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot>>)> on_reply)
{
    m_client.async_did_request_service_worker_registrations(environment_id, m_client.agent_requests().track(move(on_reply)));
}

void PageHost::request_file(Web::FileRequest request)
{
    m_client.request_file(move(request));
}

// NB: The Hub knows the worker that asks, so it needs no document.
void PageHost::request_extension_resource(URL::URL const& url, StringView method, Optional<Web::HTML::CrossProcessId>, bool, Optional<URL::URL> const&, Optional<URL::URL> const& url_that_redirected, StringView web_request_type, ExtensionResourceCallback on_complete)
{
    m_client.request_extension_resource(url, method, url_that_redirected, web_request_type, move(on_complete));
}

Web::FileSystem::Response PageHost::page_did_request_file_system_operation(Web::HTML::EnvironmentSettingsObject const& environment, Web::FileSystem::Request const& request)
{
    auto response = m_client.send_sync_but_allow_failure<Messages::WebWorkerClient::DidRequestFileSystemOperation>(environment.id(), request);
    if (!response)
        return Web::FileSystem::Response::failure(Web::FileSystem::Error::Failed);
    return response->take_response();
}

Optional<Web::FileAPI::AddedBlobURLEntry> PageHost::page_did_add_blob_url_entry(Web::HTML::EnvironmentSettingsObject const& environment, Web::FileAPI::SerializedBlobURLEntry const& entry)
{
    auto response = m_client.send_sync_but_allow_failure<Messages::WebWorkerClient::DidAddBlobUrlEntry>(environment.id(), entry);
    if (!response || !response->url().has_value())
        return {};
    return Web::FileAPI::AddedBlobURLEntry { .url = response->take_url().release_value(), .token = response->token() };
}

void PageHost::page_did_remove_blob_url_entries(Web::HTML::EnvironmentSettingsObject const& environment, Vector<Utf16String> const& urls)
{
    (void)m_client.send_sync_but_allow_failure<Messages::WebWorkerClient::DidRemoveBlobUrlEntries>(environment.id(), urls);
}

Optional<Web::FileAPI::SerializedBlobURLEntry> PageHost::page_did_request_blob_url_entry(Utf16String const& url, Optional<URL::BlobURLEntry::Token> token)
{
    auto response = m_client.send_sync_but_allow_failure<Messages::WebWorkerClient::DidRequestBlobUrlEntry>(url, token);
    if (!response)
        return {};
    return response->take_entry();
}

// A nested worker follows the display that its own worker follows.
RefPtr<Web::HTML::DedicatedWorkerThreadLink> PageHost::start_dedicated_worker(Web::HTML::WorkerAgentStartRequest&& request, Optional<Web::CompositorContextId>)
{
    Optional<Web::CompositorContextId> display_tick_context_id;
    if (auto* link = m_client.dedicated_worker_thread_link())
        display_tick_context_id = link->display_tick_context_id();
    auto started_thread = start_dedicated_worker_thread(request.owner_token, display_tick_context_id);
    if (started_thread.is_error()) {
        dbgln("Unable to start a dedicated worker: {}", started_thread.error());
        return {};
    }
    m_client.async_register_dedicated_worker(move(request), move(started_thread.value().browser_end));
    return move(started_thread.value().link);
}

void PageHost::did_terminate_dedicated_worker(Web::HTML::WorkerAgentOwnerToken owner_token)
{
    m_client.async_did_terminate_dedicated_worker(owner_token);
}

bool PageHost::wait_for_display_tick()
{
    auto* link = m_client.dedicated_worker_thread_link();
    return link && link->wait_for_display_tick();
}

void PageHost::ensure_compositor_host()
{
    if (m_compositor_host)
        return;
    m_compositor_host = create_web_worker_compositor_host(m_client);
}

void PageHost::compositor_process_lost()
{
    page().lose_canvases();
}

void PageHost::compositor_process_reconnected()
{
    page().restore_lost_canvases();
}

void PageHost::did_set_execution_ready_flag(Optional<URL::URL> creation_url)
{
    m_client.async_did_set_execution_ready_flag(move(creation_url));
}

void PageHost::did_finish_loading_worker_script()
{
    m_client.async_did_finish_loading_worker_script();
}

void PageHost::did_fail_loading_worker_script()
{
    if (auto* link = m_client.dedicated_worker_thread_link()) {
        link->report_script_load_failure_to_owner();
        Core::deferred_invoke([&client = m_client] {
            client.close_worker();
        });
        return;
    }
    m_client.async_did_fail_loading_worker_script();
}

void PageHost::page_did_request_service_worker_ready(Web::HTML::EnvironmentId const& environment_id, URL::URL const& creation_url, Function<void(IPC::ReplyOr<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot>)> on_reply)
{
    m_client.async_did_request_service_worker_ready(environment_id, creation_url, m_client.agent_requests().track(move(on_reply)));
}

void PageHost::page_did_call_service_worker_skip_waiting(Function<void()> on_finish)
{
    m_client.async_did_call_service_worker_skip_waiting(m_client.agent_requests().track([on_finish = move(on_finish)](IPC::ReplyOr<void>) { on_finish(); }));
}

void PageHost::page_did_post_message_to_service_worker(Web::ServiceWorker::ServiceWorkerClientSnapshot source, Web::ServiceWorker::ServiceWorkerId service_worker_id, Web::HTML::SerializedTransferRecord message)
{
    m_client.async_did_post_message_to_service_worker(source, service_worker_id, move(message));
}

void PageHost::page_did_post_message_to_service_worker_client(String client_id, Web::HTML::SerializedTransferRecord message)
{
    m_client.async_did_post_message_to_service_worker_client(client_id, move(message));
}

void PageHost::page_did_release_cache_objects(Web::HTML::EnvironmentId const& environment_id, Vector<u64> const& cache_ids)
{
    m_client.async_did_release_cache_objects(environment_id, cache_ids);
}

Web::HubWillReply PageHost::page_did_request_cache_storage_operation(Web::HTML::EnvironmentId const& environment_id, Web::ServiceWorker::CacheStorageRequest const& request, Function<void(IPC::ReplyOr<Web::ServiceWorker::CacheStorageResult>)> on_reply)
{
    m_client.async_did_request_cache_storage_operation(environment_id, request, m_client.agent_requests().track(move(on_reply)));
    return Web::HubWillReply::Yes;
}

void PageHost::page_did_request_navigation_preload(Web::HTML::EnvironmentId const& environment_id, Web::ServiceWorker::ServiceWorkerRegistrationId registration_id, Web::ServiceWorker::ServiceWorkerNavigationPreloadOperation operation, ByteString header_value, Function<void(IPC::ReplyOr<Optional<Web::ServiceWorker::ServiceWorkerNavigationPreloadState>>)> on_reply)
{
    m_client.async_did_request_navigation_preload(environment_id, registration_id, operation, header_value, m_client.agent_requests().track(move(on_reply)));
}

void PageHost::page_did_request_service_worker_clients(String client_id, bool is_get, bool include_uncontrolled, Web::Bindings::ClientType type, Function<void(IPC::ReplyOr<Vector<Web::ServiceWorker::ServiceWorkerClientSnapshot>>)> on_reply)
{
    m_client.async_did_request_service_worker_clients(client_id, is_get, include_uncontrolled, type, m_client.agent_requests().track(move(on_reply)));
}

Web::HubWillReply PageHost::page_did_request_service_worker_match(Web::HTML::EnvironmentId const& reserved_client, URL::URL const& url, GC::Ref<GC::Function<void(Optional<Web::ServiceWorker::ServiceWorkerControllerMatch>)>> on_match)
{
    m_client.async_did_request_service_worker_match(reserved_client, url, m_client.agent_requests().track([on_match = GC::make_root(on_match)](IPC::ReplyOr<Optional<Web::ServiceWorker::ServiceWorkerControllerMatch>> reply) {
        on_match->function()(reply.is_error() ? Optional<Web::ServiceWorker::ServiceWorkerControllerMatch> {} : reply.release_value());
    }));
    return Web::HubWillReply::Yes;
}

void PageHost::page_did_request_service_worker_claim(Function<void(IPC::ReplyOr<bool>)> on_reply)
{
    m_client.async_did_request_service_worker_claim(m_client.agent_requests().track(move(on_reply)));
}

void PageHost::page_did_request_service_worker_client_navigation(String client_id, URL::URL url, Function<void(Optional<Web::ServiceWorker::ServiceWorkerJobError>, Optional<Web::ServiceWorker::ServiceWorkerClientSnapshot>)> on_reply)
{
    m_client.async_did_request_service_worker_client_navigation(move(client_id), move(url), m_client.agent_requests().track([on_reply = move(on_reply)](IPC::ReplyOr<Messages::WebWorkerClient::DidRequestServiceWorkerClientNavigationResponse> reply) {
        if (reply.is_error())
            return on_reply(Web::ServiceWorker::ServiceWorkerJobError::TypeError, {});
        on_reply(reply.value().error(), reply.value().take_client());
    }));
}

void PageHost::page_did_request_service_worker_fetch_channel(Web::HTML::EnvironmentId const& client, Web::ServiceWorker::ServiceWorkerId service_worker_id, Function<void(bool, Optional<IPC::ChannelEnd<ServiceWorkerFetchClientEndpoint>>)> on_channel)
{
    m_client.async_did_request_service_worker_fetch_channel(client, service_worker_id, m_client.agent_requests().track([on_channel = move(on_channel)](IPC::ReplyOr<Messages::WebWorkerClient::DidRequestServiceWorkerFetchChannelResponse> reply) {
        if (reply.is_error())
            return on_channel(false, {});
        on_channel(reply.value().should_skip_fetch_events(), reply.value().take_handle());
    }));
}

void PageHost::did_change_service_worker_pending_events(bool has_pending_events)
{
    m_client.async_did_change_service_worker_pending_events(has_pending_events);
}

PageHost::PageHost(ConnectionFromClient& client)
    : m_client(client)
    , m_page(Web::Page::create(*this))
{
    setup_palette();
}

void PageHost::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_page);
}

void PageHost::page_did_import_service_worker_script(Web::ServiceWorker::ServiceWorkerScriptResource const& script)
{
    m_client.async_did_import_service_worker_script(script);
}

void PageHost::page_did_use_service_worker_script(URL::URL const& url)
{
    m_client.async_did_use_service_worker_script(url);
}

void PageHost::page_did_fetch_imported_service_worker_script_from_network()
{
    m_client.async_did_fetch_imported_service_worker_script_from_network();
}

void PageHost::page_did_fetch_subresource_with_service_worker(Web::HTML::EnvironmentId const& client, Web::ServiceWorker::ServiceWorkerId service_worker_id)
{
    m_client.async_did_fetch_subresource_with_service_worker(client, service_worker_id);
}

}
