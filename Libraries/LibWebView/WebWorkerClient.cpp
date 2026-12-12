/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/SecureContexts/AbstractOperations.h>
#include <LibWebView/Application.h>
#include <LibWebView/AudioServerControlClient.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/FileSystemStore.h>
#include <LibWebView/HSTSStore.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/ImageDecoderManager.h>
#include <LibWebView/PermissionManager.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebWorkerClient.h>
#include <LibWebView/WorkerAgentManager.h>

namespace WebView {

WebWorkerClient::WebWorkerClient(NonnullOwnPtr<IPC::Transport> transport, BrowsingSession& session, Web::HTML::WorkerAgentId agent_id, Web::HTML::AgentType agent_type)
    : IPC::ConnectionToServer<WebWorkerClientEndpoint, WebWorkerServerEndpoint>(*this, move(transport))
    , m_is_private(session.is_private())
    , m_session(session.make_weak_ptr())
    , m_request_server_site_bindings([this](RequestServerClientConnection& connection, Optional<Utf16String> const& top_level_site) {
        async_connect_to_request_server(move(connection.handle), connection.client_id, top_level_site);
    })
    , m_agent_id(agent_id)
    , m_agent_type(agent_type)
    , m_audio_tab_id(allocate_audio_tab_id())
{
}

WebWorkerClient::~WebWorkerClient()
{
    remove_blob_url_entries();
    release_file_system_handles();
    IndexedDBRegistry::the().remove_owner(*this);
}

void WebWorkerClient::set_host(WebContentClient& host)
{
    m_host = host;
    m_host_child_id = host.child_id();
}

void WebWorkerClient::did_misbehave(StringView message_name, StringView reason)
{
    // NB: A worker on a thread is one trust domain with its process, so all of that goes.
    if (auto host = m_host.strong_ref()) {
        host->did_misbehave(message_name, reason);
        shutdown();
        return;
    }
    shutdown();
}

void WebWorkerClient::die()
{
    remove_blob_url_entries();
    release_file_system_handles();
    IndexedDBRegistry::the().remove_owner(*this);
    if (auto session = m_session.strong_ref())
        session->service_worker_registry->service_worker_process_did_exit(m_agent_id);
    WorkerAgentManager::the().worker_did_die(m_agent_id);

    // NB: The process of a worker on a thread goes on, and so may its use of the decoder.
    if (m_image_decoder_client_generation.has_value())
        ImageDecoderManager::the().process_did_release_decoder(child_id(), *m_image_decoder_client_generation);

    WorkerAgentManager::the().worker_thread_did_exit(*this);
}

void WebWorkerClient::did_close_worker()
{
    forget_inside_settings_of_closing_worker();
    WorkerAgentManager::the().worker_did_close(m_agent_id);
}

void WebWorkerClient::did_close_shared_worker()
{
    WorkerAgentManager::the().shared_worker_did_close(m_agent_id);
}

void WebWorkerClient::did_finish_loading_worker_script(bool worker_is_secure_context, Optional<URL::URL> creation_url)
{
    m_script_blob_url = {};
    WorkerAgentManager::the().worker_did_finish_loading_script(m_agent_id, worker_is_secure_context);

    // https://html.spec.whatwg.org/multipage/workers.html#run-a-worker
    // 2. Set inside settings's creation URL to response's URL.
    // NB: A worker's script is of the origin of the URL that was requested, wherever a redirect leads.
    if (m_inside_settings) {
        if (auto requested_url = m_inside_settings->creation_url(); creation_url.has_value() && requested_url.has_value() && creation_url->origin().is_same_origin(requested_url->origin()))
            m_inside_settings->set_creation_url(creation_url.release_value());

        // 9. Set inside settings's execution ready flag.
        m_inside_settings->set_execution_ready_flag(true);
        ServiceWorkerRegistry::environment_became_execution_ready(m_inside_settings->id());
    }
}

void WebWorkerClient::did_fail_loading_worker_script()
{
    WorkerAgentManager::the().worker_did_fail_loading_script(m_agent_id);
}

void WebWorkerClient::did_report_outside_settings_content_security_policy_violation(u64 policy_index, String effective_directive, URL::URL resource)
{
    WorkerAgentManager::the().worker_did_report_outside_settings_content_security_policy_violation(m_agent_id, policy_index, move(effective_directive), move(resource));
}

void WebWorkerClient::remove_blob_url_entries()
{
    if (auto session = m_session.strong_ref())
        session->blob_url_store->remove_entries_added_by(WeakPtr<WebWorkerClient> { *this });
}

void WebWorkerClient::release_file_system_handles()
{
    auto session = m_session.strong_ref();
    if (session && session->file_system_store)
        session->file_system_store->release_handles_owned_by(bit_cast<FlatPtr>(this));
}

void WebWorkerClient::set_inside_settings(NonnullOwnPtr<CanonicalWorkerEnvironmentSettingsObject> inside_settings, bool may_read_local_files)
{
    m_top_level_origin = inside_settings->top_level_origin();
    m_inside_settings = move(inside_settings);
    m_may_read_local_files = may_read_local_files;
}

void WebWorkerClient::forget_inside_settings_of_closing_worker()
{
    m_inside_settings = nullptr;
    m_script_blob_url = {};
}

// The environment a worker names is its own.
Optional<CanonicalEnvironmentSettingsObject const&> WebWorkerClient::hosted_environment(Web::HTML::EnvironmentId const& environment_id) const
{
    if (!m_inside_settings || m_inside_settings->id() != environment_id)
        return {};
    return *m_inside_settings;
}

// A worker may learn the permissions only of its own top-level site; asking about any other gets just the defaults.
Messages::WebWorkerClient::DidRequestPermissionSnapshotResponse WebWorkerClient::did_request_permission_snapshot(URL::Origin top_level_origin)
{
    auto session = m_session.strong_ref();
    if (!session)
        return Web::Permissions::PermissionSnapshot {};

    auto worker_top_level_origin = m_inside_settings ? m_inside_settings->top_level_origin() : Optional<URL::Origin> {};
    if (worker_top_level_origin.has_value() && worker_top_level_origin->is_same_origin(top_level_origin) && !top_level_origin.is_opaque() && !m_permission_origins.contains_slow(top_level_origin))
        m_permission_origins.append(top_level_origin);
    return session->permission_manager->snapshot_for(m_permission_origins);
}

Optional<HTTP::Cookie::PartitionContext> WebWorkerClient::cookie_partition_context_for(URL::URL const& url) const
{
    if (!m_inside_settings || !m_inside_settings->may_use_cookies_of(url))
        return {};

    auto top_level_site = network_isolation_top_level_site(*m_inside_settings);
    if (!top_level_site.has_value())
        return {};

    return HTTP::Cookie::PartitionContext { top_level_site.release_value(), m_inside_settings->has_cross_site_ancestor() };
}

Messages::WebWorkerClient::DidRequestCookieResponse WebWorkerClient::did_request_cookie(URL::URL url, HTTP::Cookie::Source source)
{
    // RequestServer handles the cookies of HTTP requests itself, so a worker has no use for HttpOnly cookies.
    if (source == HTTP::Cookie::Source::Http) {
        did_misbehave("did_request_cookie"sv, "HTTP cookie source"sv);
        return HTTP::Cookie::VersionedCookie {};
    }

    auto partition_context = cookie_partition_context_for(url);
    if (!partition_context.has_value())
        return HTTP::Cookie::VersionedCookie {};

    HTTP::Cookie::VersionedCookie cookie;
    if (auto session = m_session.strong_ref())
        cookie.cookie = session->cookie_jar->get_cookie(url, source, partition_context, HTTP::Cookie::non_http_same_site_context(*partition_context));
    return cookie;
}

Messages::WebWorkerClient::DidRequestAllCookiesCookiestoreResponse WebWorkerClient::did_request_all_cookies_cookiestore(Web::HTML::EnvironmentId environment_id, URL::URL url)
{
    auto session = m_session.strong_ref();
    if (!session || !hosted_environment(environment_id).has_value())
        return Vector<HTTP::Cookie::Cookie> {};

    auto partition_context = cookie_partition_context_for(url);
    if (!partition_context.has_value())
        return Vector<HTTP::Cookie::Cookie> {};

    return session->cookie_jar->get_all_cookies_cookiestore(url, partition_context, HTTP::Cookie::non_http_same_site_context(*partition_context));
}

void WebWorkerClient::did_set_cookie(Web::HTML::EnvironmentId environment_id, URL::URL url, HTTP::Cookie::ParsedCookie cookie)
{
    auto session = m_session.strong_ref();
    if (!session || !hosted_environment(environment_id).has_value())
        return;

    auto partition_context = cookie_partition_context_for(url);
    if (!partition_context.has_value())
        return;

    session->cookie_jar->set_cookie(url, cookie, HTTP::Cookie::Source::NonHttp, partition_context, HTTP::Cookie::non_http_same_site_context(*partition_context));
}

Messages::WebWorkerClient::DidRequestFileSystemOperationResponse WebWorkerClient::did_request_file_system_operation(Web::HTML::EnvironmentId environment_id, Web::FileSystem::Request request)
{
    auto session = m_session.strong_ref();
    auto environment = hosted_environment(environment_id);
    if (!session || !session->file_system_store || !environment.has_value())
        return Web::FileSystem::Response::failure(Web::FileSystem::Error::Failed);

    // NB: The storage key is the one of the environment as this process knows it, not one that the worker names.
    auto storage_key = obtain_a_storage_key(*environment);
    if (!storage_key.has_value())
        return Web::FileSystem::Response::failure(Web::FileSystem::Error::Failed);
    return session->file_system_store->handle_request(storage_key->to_string(), bit_cast<FlatPtr>(this), environment_id, request);
}

Messages::WebWorkerClient::DidAddBlobUrlEntryResponse WebWorkerClient::did_add_blob_url_entry(Web::HTML::EnvironmentId environment_id, Utf16String url, Web::FileAPI::SerializedBlobURLEntry entry)
{
    auto session = m_session.strong_ref();
    auto environment = hosted_environment(environment_id);
    if (!session || !environment.has_value())
        return 0;
    entry.origin = environment->origin();

    auto added_by_local_file_content = m_may_read_local_files ? AddedByLocalFileContent::Yes : AddedByLocalFileContent::No;
    return session->blob_url_store->add_entry(move(url), move(entry), WeakPtr<WebWorkerClient> { *this }, added_by_local_file_content);
}

void WebWorkerClient::did_remove_blob_url_entries(Web::HTML::EnvironmentId environment_id, Vector<Utf16String> urls)
{
    auto environment = hosted_environment(environment_id);
    if (!environment.has_value())
        return;
    if (auto session = m_session.strong_ref())
        session->blob_url_store->remove_entries(urls, environment->origin(), WeakPtr<WebWorkerClient> { *this });
}

Messages::WebWorkerClient::DidRequestBlobUrlEntryResponse WebWorkerClient::did_request_blob_url_entry(Utf16String url, Optional<URL::BlobURLEntry::Token> token)
{
    auto session = m_session.strong_ref();
    if (!session)
        return Optional<Web::FileAPI::SerializedBlobURLEntry> {};
    return session->blob_url_store->resolve(url, token);
}

// A worker of a process that hosts an extension's pages may load each of the extension's files. Any other worker may
// load only the web-accessible files of extensions. The response does not tell a file the worker may not load from
// one that does not exist.
void WebWorkerClient::did_request_extension_resource(URL::URL url, i32 request_id)
{
    if (!m_inside_settings)
        return;

    auto extension = Application::extension_registry().extension_for_url(url);
    // FIXME: Let extensions run in private sessions once the user can allow them to.
    if (!extension || is_private() == IsPrivate::Yes) {
        async_handle_extension_resource_return(request_id, {}, {});
        return;
    }
    auto access = m_host && m_host->hosted_extension() == extension ? ExtensionResourceAccess::All : ExtensionResourceAccess::WebAccessibleOnly;
    ExtensionResourceRequester requester { .origin = m_inside_settings->origin() };
    extension->read_resource_in_background(url.serialize_path(), access, requester, [client = NonnullRefPtr { *this }, request_id](Optional<ExtensionResource> resource) {
        if (!client->is_open())
            return;
        if (!resource.has_value()) {
            client->async_handle_extension_resource_return(request_id, {}, {});
            return;
        }
        client->async_handle_extension_resource_return(request_id, move(resource->data), move(resource->response_headers));
    });
}

void WebWorkerClient::did_request_file(ByteString path, i32 request_id)
{
    if (!m_inside_settings)
        return;

    // NB: As a page, a worker reads a local file only through this broker, and only local file content may.
    if (!m_may_read_local_files) {
        async_handle_file_return(EACCES, {}, request_id);
        return;
    }

    auto file = open_local_file_for_renderer(path);
    if (file.is_error())
        async_handle_file_return(file.error().code(), {}, request_id);
    else
        async_handle_file_return(0, file.release_value(), request_id);
}

void WebWorkerClient::request_media_server_connection()
{
    // A MediaServer cannot take in new platform features once it is running, so it is not launched without them.
    Application::the().when_platform_features_are_current([weak_self = make_weak_ptr<WebWorkerClient>()] {
        auto self = weak_self.strong_ref();
        if (!self || !self->is_open())
            return;
        auto connection = connect_new_media_server_client(self->m_media_server_client, self->child_id(), self->is_private(), [weak_self]() -> ErrorOr<IPC::TransportHandle> {
            auto self = weak_self.strong_ref();
            if (!self)
                return Error::from_string_literal("The worker is gone");
            TRY(ensure_audio_server_is_running(self->m_audio_server_client, self->child_id(), self->is_private()));
            return connect_new_audio_server_client(*self->m_audio_server_client, self->m_audio_tab_id);
        });
        if (connection.is_error()) {
            warnln("Unable to connect a MediaServer client: {}", connection.error());
            self->async_media_server_connection_ready(OptionalNone {});
            return;
        }
        self->async_media_server_connection_ready(move(connection.value().handle));
    });
}

Messages::WebWorkerClient::RequestImageDecoderConnectionResponse WebWorkerClient::request_image_decoder_connection()
{
    // NB: A thread is part of its process, and what the decoder of a process may see goes by all that the process hosts.
    auto host = m_host.strong_ref();
    if (!host)
        return Optional<IPC::TransportHandle> {};
    return host->connect_new_image_decoder_client(m_image_decoder_client_generation);
}

void WebWorkerClient::did_release_image_decoder()
{
    if (auto generation = exchange(m_image_decoder_client_generation, {}); generation.has_value())
        ImageDecoderManager::the().process_did_release_decoder(child_id(), *generation);
}

Messages::WebWorkerClient::RequestCompositorConnectionResponse WebWorkerClient::request_compositor_connection()
{
    auto handle = Application::the().connect_new_compositor_canvas_client();
    if (handle.is_error()) {
        warnln("Unable to connect a worker to the compositor: {}", handle.error());
        return { Optional<IPC::TransportHandle> {}, 0 };
    }
    return { handle.release_value(), Application::the().compositor_generation() };
}

void WebWorkerClient::did_post_broadcast_channel_message(Web::HTML::PostedBroadcastChannelMessage message)
{
    if (auto settings = hosted_environment(message.environment_id); settings.has_value())
        WorkerAgentManager::the().post_broadcast_channel_message(move(message), *settings, *this, m_is_private);
}

// The worker's environment as a fetch client, from this process's record of it. What the record does not hold, such as
// the time origin or a service worker's creation URL, is as the worker describes it.
static NonnullRefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> client_context_of(CanonicalWorkerEnvironmentSettingsObject const& settings, Web::HTML::SerializedEnvironmentSettingsObject const& description)
{
    using Context = Web::Fetch::Infrastructure::ClientContext;
    auto const& origin = settings.origin();

    // The record of a service worker's environment has no creation URL.
    auto creation_url = settings.creation_url().value_or(description.environment.creation_url);

    auto is_secure_context = description.global.visit(
        [](Web::HTML::SerializedWindow const& window) { return window.associated_document.relevant_settings_object_is_secure_context; },
        [](Web::HTML::SerializedWorkerGlobalScope const& worker) { return worker.relevant_settings_object_is_secure_context; });

    // https://w3c.github.io/webappsec-mixed-content/#categorize-settings-object
    // 1. If settings' origin is a potentially trustworthy origin, then return "Prohibits Mixed Security Contexts".
    // 3. Return "Does Not Restrict Mixed Security Contexts".
    auto origin_is_potentially_trustworthy = Web::SecureContexts::is_origin_potentially_trustworthy(origin) == Web::SecureContexts::Trustworthiness::PotentiallyTrustworthy;
    auto prohibits_mixed_security_contexts = origin_is_potentially_trustworthy
        ? Web::MixedContent::ProhibitsMixedSecurityContexts::ProhibitsMixedSecurityContexts
        : Web::MixedContent::ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts;

    return make_ref_counted<Web::Fetch::Infrastructure::ClientContextSnapshot>(Context {
        .origin = origin,
        // https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#dedicated-and-shared-requests
        // AD-HOC: This process holds no record of the worker's Documents. The worker's site for cookies is its origin,
        //         unless the worker has a cross-site ancestor.
        .site_for_cookies = settings.has_cross_site_ancestor() ? URL::Origin::create_opaque() : origin,
        .environment = {
            .creation_url = creation_url,
            .top_level_creation_url = {},
            .top_level_origin = settings.top_level_origin(),
        },
        .global_kind = Context::GlobalKind::Worker,
        .is_window_of_a_top_level_navigable = Context::IsWindowOfATopLevelNavigable::No,
        .is_window_of_a_decoded_svg_image = Context::IsWindowOfADecodedSVGImage::No,
        .is_part_of_the_browser = Context::IsPartOfTheBrowser::No,
        .is_service_worker = Context::IsServiceWorker::No,
        .has_cross_site_ancestor = settings.has_cross_site_ancestor() ? Web::Fetch::Infrastructure::HasCrossSiteAncestor::Yes : Web::Fetch::Infrastructure::HasCrossSiteAncestor::No,
        .cross_origin_isolated_capability = description.cross_origin_isolated_capability,
        .is_secure_context = is_secure_context ? Context::IsSecureContext::Yes : Context::IsSecureContext::No,
        .prohibits_mixed_security_contexts = prohibits_mixed_security_contexts,
        .cache_mode_while_loading = HTTP::CacheMode::Default,
        .time_origin = description.time_origin,
        .navigable_id = {},
        .top_level_traversable_id = {},
        .id = settings.id(),
        .active_service_worker = {},
        .referrer_source = creation_url,
        .content_blocker_source_url = creation_url,
        .keepalive_quota_accountant = Web::Fetch::Infrastructure::KeepaliveQuotaAccountant::create(),
    });
}

void WebWorkerClient::did_schedule_service_worker_job(Web::ServiceWorker::ServiceWorkerJobRequest request)
{
    auto session = m_session.strong_ref();
    auto settings = hosted_environment(request.client.id);
    if (!session || !settings.has_value())
        return;
    auto const& worker_settings = static_cast<CanonicalWorkerEnvironmentSettingsObject const&>(*settings);
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { *this },
        .settings = worker_settings,
        .has_cross_site_ancestor = worker_settings.has_cross_site_ancestor(),
    };
    auto client_context = client_context_of(worker_settings, request.client);
    session->service_worker_registry->schedule_job(client_environment, move(client_context), move(request));
}

void WebWorkerClient::did_request_service_worker_registration(Web::HTML::EnvironmentId environment_id, u64 request_id, URL::URL client_url)
{
    auto session = m_session.strong_ref();
    auto settings = hosted_environment(environment_id);
    if (!session || !settings.has_value()) {
        async_service_worker_registration_lookup_finished(request_id, {});
        return;
    }
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { *this },
        .settings = *settings,
        .has_cross_site_ancestor = static_cast<CanonicalWorkerEnvironmentSettingsObject const&>(*settings).has_cross_site_ancestor(),
    };
    session->service_worker_registry->get_registration(client_environment, request_id, move(client_url));
}

void WebWorkerClient::did_request_service_worker_registrations(Web::HTML::EnvironmentId environment_id, u64 request_id)
{
    auto session = m_session.strong_ref();
    auto settings = hosted_environment(environment_id);
    if (!session || !settings.has_value()) {
        async_service_worker_registration_lookup_finished(request_id, {});
        return;
    }
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { *this },
        .settings = *settings,
        .has_cross_site_ancestor = static_cast<CanonicalWorkerEnvironmentSettingsObject const&>(*settings).has_cross_site_ancestor(),
    };
    session->service_worker_registry->get_registrations(client_environment, request_id);
}

void WebWorkerClient::did_request_service_worker_ready(Web::HTML::EnvironmentId environment_id, u64 request_id, URL::URL creation_url)
{
    auto session = m_session.strong_ref();
    auto settings = hosted_environment(environment_id);
    if (!session || !settings.has_value())
        return;
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { *this },
        .settings = *settings,
        .has_cross_site_ancestor = static_cast<CanonicalWorkerEnvironmentSettingsObject const&>(*settings).has_cross_site_ancestor(),
    };
    session->service_worker_registry->get_ready_registration(client_environment, request_id, move(creation_url));
}

void WebWorkerClient::did_post_message_to_service_worker(Web::ServiceWorker::ServiceWorkerClientSnapshot source, u64 service_worker_id, Web::HTML::SerializedTransferRecord message)
{
    auto session = m_session.strong_ref();
    if (!session)
        return;
    auto& registry = *session->service_worker_registry;
    if (registry.is_service_worker_agent(m_agent_id)) {
        registry.service_worker_did_post_message_to_service_worker(m_agent_id, service_worker_id, move(message));
        return;
    }

    auto settings = hosted_environment(source.id);
    if (!settings.has_value())
        return;
    if (source.type == Web::Bindings::ClientType::Window) {
        did_misbehave("did_post_message_to_service_worker"sv, "a worker sent a message from a window client"sv);
        return;
    }

    // This process knows which kind of worker the client is.
    source.type = m_agent_type == Web::HTML::AgentType::SharedWorker ? Web::Bindings::ClientType::Sharedworker : Web::Bindings::ClientType::Worker;
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { *this },
        .settings = *settings,
        .has_cross_site_ancestor = static_cast<CanonicalWorkerEnvironmentSettingsObject const&>(*settings).has_cross_site_ancestor(),
    };
    registry.post_message_to_service_worker(client_environment, move(source), service_worker_id, move(message));
}

void WebWorkerClient::did_post_message_to_service_worker_client(String client_id, Web::HTML::SerializedTransferRecord message)
{
    if (auto* registry = service_worker_registry_of_this_service_worker("did_post_message_to_service_worker_client"sv))
        registry->service_worker_did_post_message_to_client(m_agent_id, client_id, move(message));
}

void WebWorkerClient::did_respond_to_service_worker_heartbeat(u64 heartbeat_id)
{
    if (auto* registry = service_worker_registry_of_this_service_worker("did_respond_to_service_worker_heartbeat"sv))
        registry->service_worker_did_respond_to_heartbeat(m_agent_id, heartbeat_id);
}

void WebWorkerClient::did_release_cache_objects(Web::HTML::EnvironmentId environment_id, Vector<u64> cache_ids)
{
    auto session = m_session.strong_ref();
    if (session && hosted_environment(environment_id).has_value())
        session->service_worker_registry->cache_objects_were_released(environment_id, cache_ids);
}

void WebWorkerClient::did_request_cache_storage_operation(Web::HTML::EnvironmentId environment_id, u64 request_id, Web::ServiceWorker::CacheStorageRequest request)
{
    auto session = m_session.strong_ref();
    auto settings = hosted_environment(environment_id);
    if (!session || !settings.has_value()) {
        async_cache_storage_operation_finished(request_id, Web::ServiceWorker::CacheStorageError::InvalidStateError);
        return;
    }
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { *this },
        .settings = *settings,
        .has_cross_site_ancestor = static_cast<CanonicalWorkerEnvironmentSettingsObject const&>(*settings).has_cross_site_ancestor(),
    };
    session->service_worker_registry->cache_storage_operation(client_environment, request_id, request);
}

void WebWorkerClient::did_request_navigation_preload(Web::HTML::EnvironmentId environment_id, u64 request_id, u64 registration_id, Web::ServiceWorker::ServiceWorkerNavigationPreloadOperation operation, ByteString header_value)
{
    auto session = m_session.strong_ref();
    auto settings = hosted_environment(environment_id);
    if (!session || !settings.has_value()) {
        async_navigation_preload_settled(request_id, {});
        return;
    }
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { *this },
        .settings = *settings,
        .has_cross_site_ancestor = static_cast<CanonicalWorkerEnvironmentSettingsObject const&>(*settings).has_cross_site_ancestor(),
    };
    session->service_worker_registry->navigation_preload(client_environment, request_id, registration_id, operation, move(header_value));
}

void WebWorkerClient::did_request_service_worker_clients(u64 request_id, String client_id, bool is_get, bool include_uncontrolled, Web::Bindings::ClientType type)
{
    if (auto* registry = service_worker_registry_of_this_service_worker("did_request_service_worker_clients"sv))
        registry->service_worker_did_request_clients(m_agent_id, request_id, client_id, is_get, include_uncontrolled, type);
}

void WebWorkerClient::did_provide_service_worker_client_snapshots(u64 gather_id, Vector<Web::ServiceWorker::ServiceWorkerClientSnapshot> snapshots)
{
    auto session = m_session.strong_ref();
    if (!session)
        return;

    snapshots.remove_all_matching([&](auto const& snapshot) { return !hosted_environment(snapshot.id).has_value(); });
    session->service_worker_registry->client_did_provide_service_worker_client_snapshots(gather_id, ServiceWorkerClientConnection { *this }, move(snapshots));
}

void WebWorkerClient::did_request_service_worker_match(u64 request_id, Web::HTML::EnvironmentId reserved_client, URL::URL url)
{
    auto session = m_session.strong_ref();
    if (!session)
        return;

    // A service worker is not a service worker client, so its environment never uses a registration.
    if (m_agent_type == Web::HTML::AgentType::ServiceWorker) {
        did_misbehave("did_request_service_worker_match"sv, "a service worker asked to be matched with a registration"sv);
        return;
    }

    auto settings = hosted_environment(reserved_client);
    if (!settings.has_value()) {
        did_misbehave("did_request_service_worker_match"sv, "a worker named a reserved client that is not its own environment"sv);
        return;
    }
    ServiceWorkerClientEnvironment client_environment {
        .connection = ServiceWorkerClientConnection { *this },
        .settings = *settings,
        .has_cross_site_ancestor = static_cast<CanonicalWorkerEnvironmentSettingsObject const&>(*settings).has_cross_site_ancestor(),
    };
    async_service_worker_match_finished(request_id, session->service_worker_registry->match_reserved_client_of_worker(client_environment, url));
}

void WebWorkerClient::did_request_service_worker_fetch_channel(u64 request_id, Web::HTML::EnvironmentId client_id, u64 service_worker_id)
{
    auto session = m_session.strong_ref();
    if (!session)
        return;
    session->service_worker_registry->connect_fetch_channel(ServiceWorkerClientConnection { *this }, request_id, client_id, service_worker_id);
}

void WebWorkerClient::did_fetch_subresource_with_service_worker(Web::HTML::EnvironmentId client_id, u64 service_worker_id)
{
    if (auto session = m_session.strong_ref())
        session->service_worker_registry->client_did_fetch_subresource(ServiceWorkerClientConnection { *this }, client_id, service_worker_id);
}

void WebWorkerClient::did_request_service_worker_claim(u64 request_id)
{
    if (auto* registry = service_worker_registry_of_this_service_worker("did_request_service_worker_claim"sv))
        registry->service_worker_did_request_claim(m_agent_id, request_id);
}

void WebWorkerClient::did_request_service_worker_client_navigation(u64 request_id, String client_id, URL::URL url)
{
    if (auto* registry = service_worker_registry_of_this_service_worker("did_request_service_worker_client_navigation"sv))
        registry->service_worker_did_request_client_navigation(m_agent_id, request_id, client_id, url);
}

void WebWorkerClient::did_change_service_worker_pending_events(bool has_pending_events)
{
    if (auto* registry = service_worker_registry_of_this_service_worker("did_change_service_worker_pending_events"sv))
        registry->service_worker_did_change_pending_events(m_agent_id, has_pending_events);
}

ServiceWorkerRegistry* WebWorkerClient::service_worker_registry_of_this_service_worker(StringView message_name)
{
    auto session = m_session.strong_ref();
    if (!session)
        return nullptr;
    if (m_agent_type != Web::HTML::AgentType::ServiceWorker) {
        did_misbehave(message_name, "thread runs no service worker"sv);
        return nullptr;
    }
    // A worker that the registry has stopped may still have been finishing what it reports.
    if (!session->service_worker_registry->is_service_worker_agent(m_agent_id))
        return nullptr;
    return session->service_worker_registry.ptr();
}

void WebWorkerClient::did_import_service_worker_script(Web::ServiceWorker::ServiceWorkerScriptResource script)
{
    if (auto* registry = service_worker_registry_of_this_service_worker("did_import_service_worker_script"sv))
        registry->service_worker_did_import_script(m_agent_id, move(script));
}

void WebWorkerClient::did_use_service_worker_script(URL::URL url)
{
    if (auto* registry = service_worker_registry_of_this_service_worker("did_use_service_worker_script"sv))
        registry->service_worker_did_use_script(m_agent_id, move(url));
}

void WebWorkerClient::did_fetch_imported_service_worker_script_from_network()
{
    if (auto* registry = service_worker_registry_of_this_service_worker("did_fetch_imported_service_worker_script_from_network"sv))
        registry->service_worker_did_fetch_imported_script_from_network(m_agent_id);
}

void WebWorkerClient::did_run_service_worker(Web::ServiceWorker::RunServiceWorkerResult result, Vector<String> event_types_to_handle)
{
    if (auto* registry = service_worker_registry_of_this_service_worker("did_run_service_worker"sv))
        registry->service_worker_did_run(m_agent_id, result, move(event_types_to_handle));
}

void WebWorkerClient::did_finish_service_worker_lifecycle_event(Web::ServiceWorker::ServiceWorkerLifecycleEvent event, bool succeeded)
{
    if (auto* registry = service_worker_registry_of_this_service_worker("did_finish_service_worker_lifecycle_event"sv))
        registry->service_worker_did_finish_lifecycle_event(m_agent_id, event, succeeded);
}

void WebWorkerClient::did_call_service_worker_skip_waiting(u64 request_id)
{
    if (auto* registry = service_worker_registry_of_this_service_worker("did_call_service_worker_skip_waiting"sv))
        registry->service_worker_did_call_skip_waiting(m_agent_id, request_id);
}

void WebWorkerClient::register_dedicated_worker(Web::HTML::WorkerAgentStartRequest request, IPC::TransportHandle worker_transport)
{
    auto outside_settings = hosted_environment(request.outside_settings.id);
    WorkerAgentManager::the().register_dedicated_worker(*this, outside_settings, move(request), move(worker_transport));
}

Messages::WebWorkerClient::ConnectToIndexedDbResponse WebWorkerClient::connect_to_indexed_db(Web::HTML::EnvironmentId environment_id)
{
    auto session = this->session();
    auto environment = hosted_environment(environment_id);
    if (!session || !environment.has_value())
        return OptionalNone {};
    auto storage_key = obtain_a_storage_key(*environment);
    if (!storage_key.has_value())
        return OptionalNone {};
    return IndexedDBRegistry::the().connect(*session, storage_key->to_string(), *this);
}

void WebWorkerClient::indexed_db_request(u64 client_id, ByteBuffer request)
{
    if (!IndexedDBRegistry::the().handle_request(*this, client_id, request.bytes()))
        did_misbehave("indexed_db_request"sv, "the request is for another process's client, or doesn't decode"sv);
}

void WebWorkerClient::disconnect_from_indexed_db(u64 client_id)
{
    IndexedDBRegistry::the().disconnect(*this, client_id);
}

void WebWorkerClient::indexed_db_events(u64 client_id, ByteBuffer events)
{
    async_indexed_db_events(client_id, events.bytes());
}

}
