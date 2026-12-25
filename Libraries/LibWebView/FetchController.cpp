/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Directory.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/MimeData.h>
#include <LibFetch/Fetch/Engine/EngineCommand.h>
#include <LibFetch/Fetch/Engine/EngineEvent.h>
#include <LibFetch/Fetch/Engine/EngineEventSink.h>
#include <LibFetch/Fetch/Engine/InlineFetchExecutor.h>
#include <LibFetch/Fetch/Engine/KnownHSTSHostProvider.h>
#include <LibFetch/Fetch/Engine/NetworkActivityObservers.h>
#include <LibFetch/Fetch/Engine/NetworkLoadRequest.h>
#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
#include <LibFetch/Fetch/Engine/WholeBodyRead.h>
#include <LibFetch/Fetch/Fetching/EngineFetching.h>
#include <LibFetch/Fetch/Fetching/FetchEngine.h>
#include <LibFetch/Fetch/Fetching/NetworkObserverHooks.h>
#include <LibFetch/Fetch/Fetching/RequestHeaders.h>
#include <LibFetch/Fetch/Infrastructure/FetchControlBlock.h>
#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibFetch/Fetch/Infrastructure/PreflightCache.h>
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibFetch/Loader/LocalResources.h>
#include <LibFetch/WebDriver/BiDiNetwork.h>
#include <LibHTTP/Cache/Utilities.h>
#include <LibHTTP/HSTS/ParsedHSTSPolicy.h>
#include <LibHTTP/HSTSPreloadData.h>
#include <LibHTTP/Header.h>
#include <LibRequests/Request.h>
#include <LibThreading/ThreadPool.h>
#include <LibURL/ExtensionScheme.h>
#include <LibWebCommon/HighResolutionTime/Clocks.h>
#include <LibWebCommon/Loader/ContentBlocking.h>
#include <LibWebCommon/Loader/FileResponseHeaders.h>
#include <LibWebView/Application.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/FetchController.h>
#include <LibWebView/HSTSStore.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebDriverBiDi.h>

namespace WebView {

namespace {

// Answers from the HSTS preload list and from the browsing session's own store, which the UI process holds.
class SessionKnownHSTSHostProvider final : public Web::Fetch::Engine::KnownHSTSHostProvider {
public:
    explicit SessionKnownHSTSHostProvider(BrowsingSession& session)
        : m_session(session)
    {
    }

    virtual Optional<bool> known_answer(String const& host) const override
    {
        if (HTTP::HSTSPreloadData::the().is_known_preloaded_hsts_host(HTTP::HSTS::canonicalize_domain_name(host)))
            return true;
        auto session = m_session.strong_ref();
        return session && session->hsts_store && session->hsts_store->is_known_hsts_host(host);
    }

    virtual void look_up(Web::Fetch::Infrastructure::FetchParams const&, String const& host, Function<void(bool is_known)> on_answer) override
    {
        on_answer(known_answer(host).value());
    }

private:
    WeakPtr<BrowsingSession> m_session;
};

class SessionAuthenticationEntries final : public Web::Fetch::Engine::AuthenticationEntries {
public:
    explicit SessionAuthenticationEntries(BrowsingSession& session)
        : m_session(session)
    {
    }

    virtual void look_up(Web::Fetch::Infrastructure::FetchParams const& fetch_params, URL::URL const& url, ByteString const& realm, Function<void(Optional<u64> entry_id)> on_answer) override
    {
        Optional<u64> entry_id;
        auto site = top_level_site(fetch_params);
        if (auto session = m_session.strong_ref(); session && site.has_value())
            entry_id = session->authentication_store.entry_for_realm(*site, url, realm);
        on_answer(entry_id);
    }

    // Navigating prompts for a navigation request, and no other fetch of this process has a user to prompt.
    virtual Function<void()> prompt(Web::Fetch::Infrastructure::FetchParams const&, URL::URL const&, ByteString const&, Function<void(Optional<u64> entry_id)> on_complete) override
    {
        on_complete({});
        return [] { };
    }

    virtual void store_url_credentials(Web::Fetch::Infrastructure::FetchParams const& fetch_params, URL::URL const& url, ByteString const& realm) override
    {
        auto site = top_level_site(fetch_params);
        if (auto session = m_session.strong_ref(); session && site.has_value())
            session->authentication_store.set_credentials(*site, url, realm, AuthenticationStore::credentials_of(url));
    }

private:
    static Optional<Utf16String> top_level_site(Web::Fetch::Infrastructure::FetchParams const& fetch_params)
    {
        auto network_isolation_key = Web::Fetch::Infrastructure::determine_the_network_partition_key(fetch_params.request());
        return network_isolation_key.map([](auto const& key) { return key.top_level_site; });
    }

    WeakPtr<BrowsingSession> m_session;
};

}

Web::Fetch::Engine::FetchExecutor& fetch_executor(BrowsingSession& session)
{
    if (!session.fetch_executor) {
        Web::Fetch::Engine::FetchExecutorServices services {
            .event_loop = Core::EventLoop::current_weak(),
            .known_hsts_host_provider = make_ref_counted<SessionKnownHSTSHostProvider>(session),
            .authentication_entries = make_ref_counted<SessionAuthenticationEntries>(session),
            .preflight_cache = make_ref_counted<Web::Fetch::Infrastructure::PreflightCache>(),
        };
        auto engine = make<Web::Fetch::Fetching::FetchEngine>(ui_process_network_activity_observers(), make<Web::Fetch::Engine::FetchEngineRecords::Agent>());
        session.fetch_executor = Web::Fetch::Engine::InlineFetchExecutor::create(move(services), move(engine));
    }
    return *session.fetch_executor;
}

NonnullRefPtr<NetworkLoader> NetworkLoader::create(ClientProvider client_provider, ContentBlocking content_blocking, MayReadLocalFile may_read_local_file)
{
    return adopt_ref(*new NetworkLoader(move(client_provider), content_blocking, may_read_local_file));
}

NonnullRefPtr<NetworkLoader> NetworkLoader::create(BrowsingSession& session, ViewImplementation const* view, MayReadLocalFile may_read_local_file, Optional<NavigationFrame> frame, RefPtr<PartitionedRequestServerClient> previous_client)
{
    auto content_blocking = Application::the().content_blocking_enabled() ? ContentBlocking::Enabled : ContentBlocking::Disabled;
    auto performance_owner = view ? view->owner_view_id().value_or(view->view_id()) : Optional<u64> {};
    auto network_loader = create(client_provider_for(session, performance_owner, move(frame), move(previous_client)), content_blocking, may_read_local_file);
    if (Application::web_content_options().proxy_autoconfig_url.has_value())
        network_loader->set_uses_proxy_autoconfig();
    if (view && view->disk_cache_enabled_for_navigations_for_testing())
        network_loader->set_disk_cache_enabled_for_testing();
    network_loader->set_sites_without_content_blocking(Application::the().sites_without_content_blocking());
    return network_loader;
}

NonnullRefPtr<Web::LoaderConfigSnapshot const> NetworkLoader::loader_config() const
{
    auto snapshot = Web::current_loader_config();
    if (!m_site_compatibility_data_for_testing)
        return snapshot;
    auto config = snapshot->config;
    config.site_compatibility = *m_site_compatibility_data_for_testing;
    return make_ref_counted<Web::LoaderConfigSnapshot>(move(config));
}

NetworkLoader::NetworkLoader(ClientProvider client_provider, ContentBlocking content_blocking, MayReadLocalFile may_read_local_file)
    : m_client_provider(move(client_provider))
    , m_content_blocking(content_blocking)
    , m_may_read_local_file(may_read_local_file)
{
}

NetworkLoader::ClientProvider NetworkLoader::client_provider_for(BrowsingSession& session, Optional<u64> performance_owner, Optional<NavigationFrame> frame, RefPtr<PartitionedRequestServerClient> previous_client)
{
    return [weak_session = session.make_weak_ptr(), performance_owner, frame, previous_client = move(previous_client)](Optional<NavigationRequestSites> const& sites) -> ErrorOr<NonnullRefPtr<PartitionedRequestServerClient>> {
        auto session = weak_session.strong_ref();
        if (!session)
            return Error::from_string_literal("The browsing session has ended");
        if (previous_client && sites.has_value() && previous_client->sites() == sites && previous_client->client().is_open()) {
            auto id = previous_client->client_id();
            auto instance = RequestServerManager::the().instance_for_client(id);
            if (instance && instance->session() == session.ptr() && instance->navigation_client_matches(id, performance_owner, frame))
                return NonnullRefPtr { *previous_client };
        }
        return PartitionedRequestServerClient::connect(*session, sites, performance_owner, frame);
    };
}

void NetworkLoader::requester_did_close()
{
    m_requester_closed = true;
    ExtensionWebRequests::requester_did_close(m_resource_requester_id);
}

bool NetworkLoader::content_blocking_enabled_for_url(Optional<URL::URL> const& top_level_creation_url) const
{
    if (m_content_blocking == ContentBlocking::Disabled)
        return false;
    if (!top_level_creation_url.has_value())
        return true;
    auto site = Web::content_blocking_site(*top_level_creation_url);
    return !site.has_value() || !m_sites_without_content_blocking.contains(*site);
}

RefPtr<Web::Fetch::Engine::NetworkTransportHandle> NetworkLoader::load(Web::Fetch::Engine::NetworkLoadRequest& request, OnHeadersReceived on_headers_received, OnDataReceived on_data_received, OnCachedBodyAvailable on_cached_body_available, OnComplete on_complete, Requests::RequestClient::TransferLease transfer_lease)
{
    auto const& url = request.url().value();
    request.start_timer();

    if (!url.scheme().is_one_of("http"sv, "https"sv) && content_blocking_enabled_for_url(request.top_level_creation_url())) {
        auto source_url = request.source_url().value_or(url);
        if (Web::ContentBlocker::the().is_filtered(url, source_url, request.destination(), request.initiator_type(), request.request_mode(), request.method())) {
            on_complete(false, {}, "Request was blocked"sv, {});
            return nullptr;
        }
    }

    if (url.scheme() == "file"sv) {
        load_local_file(request, move(on_headers_received), move(on_data_received), move(on_complete));
        return nullptr;
    }

    if (url.scheme().is_one_of("about"sv, "resource"sv)) {
        load_local_resource(request, move(on_headers_received), move(on_data_received), move(on_complete));
        return nullptr;
    }

    if (URL::is_extension_scheme(url.scheme())) {
        load_extension_resource(request, move(on_headers_received), move(on_data_received), move(on_complete));
        return nullptr;
    }

    if (url.scheme().is_one_of("http"sv, "https"sv))
        return load_over_the_network(request, move(on_headers_received), move(on_data_received), move(on_cached_body_available), move(on_complete), transfer_lease);

    auto error = ByteString::formatted("Protocol not implemented: {}", url.scheme());
    on_complete(false, {}, error, {});
    return nullptr;
}

RefPtr<Web::Fetch::Engine::NetworkTransportHandle> NetworkLoader::load_over_the_network(Web::Fetch::Engine::NetworkLoadRequest& request, OnHeadersReceived on_headers_received, OnDataReceived on_data_received, OnCachedBodyAvailable on_cached_body_available, OnComplete on_complete, Requests::RequestClient::TransferLease transfer_lease)
{
    // FIXME: Evaluate the PAC file to find the proxy for the request.
    if (m_uses_proxy_autoconfig) {
        on_complete(false, {}, "PAC proxy configurations are not supported"sv, {});
        return nullptr;
    }

    Optional<NavigationRequestSites> sites;
    if (auto const& key = request.network_isolation_key(); key.has_value())
        sites = NavigationRequestSites { .top_level_site = key->top_level_site, .frame_site = key->frame_site };

    if (!m_client || m_client->sites() != sites || !m_client->client().is_open()) {
        auto client = m_client_provider(sites);
        if (client.is_error()) {
            on_complete(false, {}, "RequestServer is currently unavailable"sv, {});
            return nullptr;
        }
        m_client = client.release_value();
    }
    NonnullRefPtr client = *m_client;

    auto originating_page_id = request.originating_page_id().map([](auto page_id) { return page_id.value(); }).value_or(0);
    auto headers = request.headers().with_normalized_values();
    if (m_disk_cache_enabled_for_testing) {
        auto headers_for_testing = HTTP::HeaderList::create(headers->headers());
        headers_for_testing->set({ HTTP::TEST_CACHE_ENABLED_HEADER, "1"sv });
        headers = headers_for_testing;
    }
    if (m_silent_auth_cookie_status.has_value()) {
        request.set_web_request_type({});
        if (auto const& previous = request.url_that_redirected(); previous.has_value() && !previous->origin().is_same_site(request.url()->origin()))
            m_silent_auth_cookie_status = HTTP::Cookie::SameSiteStatus::CrossSite;
        request.set_same_site_context({ .status = *m_silent_auth_cookie_status, .is_top_level_navigation = false, .is_safe_method = request.same_site_context().is_safe_method });
    }
    auto protocol_request = client->client().start_request(request.method(), request.url().value(), request.same_site_context(), *headers, request.body(), request.cache_mode(), request.include_credentials(), transfer_lease, {}, Requests::RequestClient::CacheMissNotification::No, originating_page_id, request.network_isolation_key(), request.web_request_type(), request.web_request_document_url(), {}, {}, request.redirect_chain_id(), request.allows_http_authentication(), request.authentication_entry_id());
    if (!protocol_request) {
        on_complete(false, {}, "Failed to start network request"sv, {});
        return nullptr;
    }

    auto network_transport = Web::Fetch::Engine::NetworkTransportHandle::create(*protocol_request);

    // NB: The request's callbacks keep its client, which its RequestServer counts while they live.
    auto protocol_headers_received = [on_headers_received = move(on_headers_received), network_transport](auto const& response_headers, auto status_code, auto const& reason_phrase, auto cache_state) {
        on_headers_received(network_transport.ptr(), response_headers, move(status_code), reason_phrase, cache_state);
    };
    auto protocol_data_received = [on_data_received = move(on_data_received), network_transport](auto data) {
        on_data_received(network_transport.ptr(), move(data));
    };
    auto protocol_complete = [self = NonnullRefPtr { *this }, on_complete = move(on_complete), network_transport, client](u64 total_size, Requests::RequestTimingInfo const& timing_info, Optional<Requests::NetworkError> const& network_error) {
        if (network_error == Requests::NetworkError::CanceledByEmbedder)
            self->m_canceled_a_load = true;
        NetworkRequestEnd network_request_end {
            .request_id = network_transport->request_id(),
            .transport_id = network_transport->id(),
            .total_size = total_size,
            .network_error = network_error,
        };
        if (!network_error.has_value()) {
            on_complete(true, timing_info, {}, network_request_end);
            return;
        }
        auto error_description = ByteString::formatted("Request finished with error: {}", Requests::network_error_to_string(*network_error));
        on_complete(false, timing_info, error_description, network_request_end);
    };
    auto protocol_cached_body_available = [on_cached_body_available = move(on_cached_body_available)](auto data) {
        on_cached_body_available(move(data));
    };

    protocol_request->set_unbuffered_request_callbacks(move(protocol_headers_received), move(protocol_data_received), move(protocol_cached_body_available), move(protocol_complete));
    return network_transport;
}

// An about: page or a resource of the browser, which the fetch receives once the event loop next turns.
void NetworkLoader::load_local_resource(Web::Fetch::Engine::NetworkLoadRequest& request, OnHeadersReceived on_headers_received, OnDataReceived on_data_received, OnComplete on_complete)
{
    auto const& url = request.url().value();
    auto resource = url.scheme() == "about"sv ? Web::load_about_page(url) : Web::load_resource(url);
    Core::deferred_invoke([resource = move(resource), on_headers_received = move(on_headers_received), on_data_received = move(on_data_received), on_complete = move(on_complete)] mutable {
        if (resource.is_error()) {
            on_complete(false, {}, resource.error(), {});
            return;
        }
        on_headers_received(nullptr, *resource.value().response_headers, {}, {}, Requests::CacheState::NotCached);
        on_data_received(nullptr, Requests::ResponseData::from_bytes(resource.value().data));
        on_complete(true, {}, {}, {});
    });
}

// A file of an extension, which the fetch receives once the Hub has read it. A file that the navigation may not load
// fails just as a missing one does, so that a page cannot tell that it exists.
void NetworkLoader::load_extension_resource(Web::Fetch::Engine::NetworkLoadRequest& request, OnHeadersReceived on_headers_received, OnDataReceived on_data_received, OnComplete on_complete)
{
    auto const& url = request.url().value();

    auto extension = Application::extension_registry().extension_for_url(url);
    Optional<ExtensionResourceAccess> access;
    if (extension && extension->may_run_in(m_extension_access.is_private)) {
        switch (m_extension_access.scope) {
        case ExtensionNavigationAccess::Scope::None:
            break;
        case ExtensionNavigationAccess::Scope::WebAccessibleResources:
            access = ExtensionResourceAccess::WebAccessibleOnly;
            break;
        case ExtensionNavigationAccess::Scope::OneExtension:
            access = m_extension_access.extension_uuid == extension->uuid() ? ExtensionResourceAccess::All : ExtensionResourceAccess::WebAccessibleOnly;
            break;
        case ExtensionNavigationAccess::Scope::EveryExtension:
            access = ExtensionResourceAccess::All;
            break;
        }
    }
    auto requester = m_extension_access.requester;
    // NB: A navigation that a redirect led here gets only the web-accessible files of extensions, whoever started it.
    if (access.has_value() && request.url_that_redirected().has_value() && !extension->narrow_access_after_redirect(url.serialize_path(), *request.url_that_redirected(), *access, requester))
        access = {};
    if (!access.has_value()) {
        Core::deferred_invoke([on_complete = move(on_complete)] {
            on_complete(false, {}, "The extension has no such file"sv, {});
        });
        return;
    }

    // NB: A fetch that was stopped before this load started has closed its requester already, and nothing would retire
    //     the event of the load. A load that waits for no listener has no event, so it goes on.
    if (access != ExtensionResourceAccess::All && m_requester_closed) {
        Core::deferred_invoke([on_complete = move(on_complete)] {
            on_complete(false, {}, "The load was stopped"sv, {});
        });
        return;
    }

    auto load = [self = NonnullRefPtr { *this }, extension = extension.release_nonnull(), path = url.serialize_path(), access = *access, requester, on_headers_received = move(on_headers_received), on_data_received = move(on_data_received), on_complete = move(on_complete)](bool may_load) mutable {
        if (!may_load) {
            // NB: Only a listener refuses the load, which the page sees fail as a missing file does.
            self->m_canceled_a_load = true;
            on_complete(false, {}, "The extension has no such file"sv, {});
            return;
        }
        extension->read_resource_in_background(path, access, requester, [on_headers_received = move(on_headers_received), on_data_received = move(on_data_received), on_complete = move(on_complete)](Optional<ExtensionResource> resource) {
            if (!resource.has_value()) {
                on_complete(false, {}, "The extension has no such file"sv, {});
                return;
            }
            auto headers = HTTP::HeaderList::create(move(resource->response_headers));
            on_headers_received(nullptr, *headers, {}, {}, Requests::CacheState::NotCached);
            on_data_received(nullptr, Requests::ResponseData::from_bytes(resource->data));
            on_complete(true, {}, {}, {});
        });
    };
    // NB: The extension's blocking listeners may cancel a navigation to its web-accessible files, as they may cancel a
    //     page's request for one. A navigation that may load every file comes from the extension or the browser's UI:
    //     the extension's own pages must load while its background page starts, so they wait for no listener.
    if (access == ExtensionResourceAccess::All) {
        load(true);
        return;
    }
    auto const& frame = m_extension_access.frame;
    ExtensionWebRequest web_request { .id = 0, .url = url, .method = request.method(), .resource_type = request.web_request_type(), .document_url = frame.inherited_url.has_value() ? frame.inherited_url : request.web_request_document_url(), .document_origin = frame.document_origin, .parent_document_url = frame.parent_document_url, .request_headers = {}, .status_code = {}, .response_headers = {}, .from_cache = false, .tab_id = m_extension_access.tab_id, .redirect_url = {}, .error = {}, .frame_id = frame.frame_id, .parent_frame_id = frame.parent_frame_id, .is_of_background_page = false };
    web_request.is_private = m_extension_access.is_private == IsPrivate::Yes;
    ExtensionWebRequests::will_load_extension_resource(move(web_request), m_resource_requester_id, move(load));
}

void NetworkLoader::load_local_file(Web::Fetch::Engine::NetworkLoadRequest& request, OnHeadersReceived on_headers_received, OnDataReceived on_data_received, OnComplete on_complete)
{
    if (m_may_read_local_file == MayReadLocalFile::No) {
        on_complete(false, {}, "The UI process may not read this file"sv, {});
        return;
    }

    // NB: The UI process reads the file off its main thread, and answers on the loop the fetch runs on.
    auto path = request.url()->file_path();
    auto is_shared_worker = request.destination() == Web::Fetch::Infrastructure::Request::Destination::SharedWorker;
    Threading::ThreadPool::the().submit([path = move(path), is_shared_worker, event_loop = Core::EventLoop::current_weak(), on_headers_received = move(on_headers_received), on_data_received = move(on_data_received), on_complete = move(on_complete)] mutable {
        struct LocalFile {
            ByteBuffer contents;
            time_t modified_time { 0 };
        };
        auto read_local_file = [&] -> ErrorOr<LocalFile> {
            auto file = TRY(Core::File::adopt_handle(TRY(open_local_file_for_renderer(path)).take_handle(), Core::File::OpenMode::Read));
            if (TRY(Core::Directory::is_valid_directory(file->handle())))
                return Error::from_errno(EISDIR);
            auto stat = TRY(file->stat());
            if (!is_shared_worker)
                return LocalFile { TRY(file->read_until_eof()), stat.st_mtime };

            if (static_cast<u64>(stat.st_size) > maximum_worker_script_size)
                return Error::from_errno(EFBIG);

            // NB: The file may grow while we read it.
            ByteBuffer contents;
            TRY(contents.try_ensure_capacity(stat.st_size));
            Array<u8, 16 * KiB> buffer;
            while (!file->is_eof()) {
                auto bytes = TRY(file->read_some(buffer));
                if (bytes.size() > maximum_worker_script_size - contents.size())
                    return Error::from_errno(EFBIG);
                TRY(contents.try_append(bytes));
            }
            return LocalFile { move(contents), stat.st_mtime };
        };
        auto local_file = read_local_file();
        event_loop->deferred_invoke([path = move(path), local_file = move(local_file), on_headers_received = move(on_headers_received), on_data_received = move(on_data_received), on_complete = move(on_complete)] mutable {
            if (local_file.is_error()) {
                auto error = ByteString::formatted("{}", local_file.error());
                on_complete(false, {}, error, {});
                return;
            }
            auto headers = Web::response_headers_for_file(path, local_file.value().contents.bytes(), local_file.value().modified_time);
            on_headers_received(nullptr, *headers, {}, {}, Requests::CacheState::NotCached);
            on_data_received(nullptr, Requests::ResponseData::from_bytes(local_file.value().contents));
            on_complete(true, {}, {}, {});
        });
    });
}

class FetchController::EventSink final : public Web::Fetch::Engine::EngineEventSink {
public:
    explicit EventSink(FetchController& fetch)
        : m_fetch(fetch)
    {
    }

    virtual void handle_event(Web::Fetch::Engine::EngineEvent event) override
    {
        if (auto fetch = m_fetch.strong_ref())
            fetch->handle_event(move(event));
    }

private:
    WeakPtr<FetchController> m_fetch;
};

NonnullRefPtr<FetchController> fetch(BrowsingSession& session, NonnullRefPtr<Web::Fetch::Infrastructure::Request> request, NonnullRefPtr<NetworkLoader> network_loader, FetchController::ResponseBody response_body, FetchController::ManualRedirects manual_redirects, FetchController::FetchAlgorithms algorithms)
{
    (void)request->ensure_network_observation();

    // https://fetch.spec.whatwg.org/#concept-fetch
    // 1. Assert: request's mode is "navigate" or processEarlyHintsResponse is null.
    // NB: The UI process's fetches have no processEarlyHintsResponse.

    // 2. Let taskDestination be null.
    // NB: The fetch's tasks run on the UI process's event loop.

    // 3. Let crossOriginIsolatedCapability be false.
    auto cross_origin_isolated_capability = Web::HTML::CanUseCrossOriginIsolatedAPIs::No;

    // 4. Populate request from client given request.
    // NB: The request names its traversable for user prompts and policy container, and holds its client's snapshot, so
    //     only its origin can be "client".
    if (auto const* origin = request->origin().get_pointer<Web::Fetch::Infrastructure::Request::Origin>(); origin && *origin == Web::Fetch::Infrastructure::Request::Origin::Client) {
        VERIFY(request->client_snapshot());
        request->set_origin(request->client_snapshot()->origin);
    }

    // 5. If request's client is non-null, then:
    if (auto const& client = request->client_snapshot()) {
        // 1. Set taskDestination to request's client's global object.
        // NB: See step 2.

        // 2. Set crossOriginIsolatedCapability to request's client's cross-origin isolated capability.
        cross_origin_isolated_capability = client->cross_origin_isolated_capability;
    }

    // 6. If useParallelQueue is true, then set taskDestination to the result of starting a new parallel queue.

    // 7. Let timingInfo be a new fetch timing info whose start time and post-redirect start time are the coarsened
    //    shared current time given crossOriginIsolatedCapability, and render-blocking is set to request's
    //    render-blocking.
    auto timing_info = Web::Fetch::Infrastructure::FetchTimingInfo::create();
    auto now = Web::HighResolutionTime::coarsened_shared_current_time(cross_origin_isolated_capability);
    timing_info->set_start_time(now);
    timing_info->set_post_redirect_start_time(now);
    timing_info->set_render_blocking(request->render_blocking());

    // 8. Let fetchParams be a new fetch params whose request is request, timing info is timingInfo, process request
    //    body chunk length is processRequestBodyChunkLength, process request end-of-body is processRequestEndOfBody,
    //    process early hints response is processEarlyHintsResponse, process response is processResponse, process
    //    response consume body is processResponseConsumeBody, process response end-of-body is processResponseEndOfBody,
    //    task destination is taskDestination, and cross-origin isolated capability is crossOriginIsolatedCapability.
    // NB: The UI process keeps no registry of controllers, so the fetch has no controller token.
    auto fetch_params = Web::Fetch::Infrastructure::FetchParams::create({}, Web::Fetch::Infrastructure::FetchControlBlock::create(), request, move(timing_info), network_loader->loader_config());
    fetch_params->set_cross_origin_isolated_capability(cross_origin_isolated_capability);
    fetch_params->set_has_response_body_transfer_lease(response_body == FetchController::ResponseBody::LeftInRequestServer);
    fetch_params->set_caller_processes_manual_redirects(manual_redirects == FetchController::ManualRedirects::Processed);
    auto controller = adopt_ref(*new FetchController(session, fetch_params, move(algorithms)));
    controller->m_network_loader = network_loader;

    // 9. If request's body is a byte sequence, then set request's body to request's body as a body.
    if (auto* buffer = request->body().get_pointer<ByteBuffer>())
        request->set_body(Web::Fetch::Infrastructure::FetchBody::from_bytes(Core::ImmutableBytes::adopt(move(*buffer))));

    // 10. Run the WebDriver BiDi clone network request body steps with request.
    // FIXME: Run the WebDriver BiDi clone network request body steps.

    // 11. If all of the following conditions are true:
    //     - request's URL's scheme is an HTTP(S) scheme
    //     - request's mode is "same-origin", "cors", or "no-cors"
    //     - request's client is not null, and request's client's global object is a Window object
    //     - request's method is `GET`
    //     - request's unsafe-request flag is not set or request's header list is empty
    //     then:
    //     1. Assert: request's origin is same origin with request's client's origin.
    //     2. Let onPreloadedResponseAvailable be an algorithm that runs the following step given a response
    //        response: set fetchParams's preloaded response candidate to response.
    //     3. Let foundPreloadedResource be the result of invoking consume a preloaded resource for request's
    //        window, given request's URL, request's destination, request's mode, request's credentials mode,
    //        request's integrity metadata, and onPreloadedResponseAvailable.
    //     4. If foundPreloadedResource is true and fetchParams's preloaded response candidate is null, then set
    //        fetchParams's preloaded response candidate to "pending".
    // AD-HOC: A request whose Window client another process hosts consumes no preloaded resource.

    // 12. If request's header list does not contain `Accept`, then:
    Web::Fetch::Fetching::append_accept_header_if_missing(*request);

    // 13. If request's header list does not contain `Accept-Language` and request's client is non-null:
    // FIXME: Append the WebDriver BiDi emulated language for request's client.

    // 14. If request's header list does not contain `Accept-Language`, then user agents should append
    //     (`Accept-Language, an appropriate header value) to request's header list.
    Web::Fetch::Fetching::append_accept_language_header_if_missing(*request, fetch_params->loader_config());

    // 15. If request's internal priority is null, then use request's priority, initiator, destination, and
    //     render-blocking in an implementation-defined manner to set request's internal priority to an
    //     implementation-defined object.

    // 16. If request is a subresource request, then:
    //     1. Let record be a new fetch record whose request is request and controller is fetchParams's controller.
    //     2. Append record to request's client's fetch group's fetch records.
    // AD-HOC: A client another process hosts has its fetch group there.

    auto& url_list = request->url_list();
    for (size_t i = 0; i < url_list.size(); ++i) {
        if (i == 0) {
            auto entry = rebind_blob_url_entry(session.blob_url_store.ptr(), url_list[i], &controller->m_blob_content_script_precursor);
            // NB: Scheme fetch copies the blob into the response body.
            if (entry.has_value() && request->destination() == Web::Fetch::Infrastructure::Request::Destination::SharedWorker) {
                if (auto const* blob = entry->object.get_pointer<Web::FileAPI::SerializedBlobURLEntry::Blob>(); blob && blob->data.size() > maximum_worker_script_size)
                    entry.clear();
            }
            fetch_params->set_blob_url_entry(move(entry));
        } else {
            (void)rebind_blob_url_entry(session.blob_url_store.ptr(), url_list[i]);
        }
    }

    // 17. Run main fetch given fetchParams.
    // https://fetch.spec.whatwg.org/#concept-main-fetch
    // NB: This is main fetch given recursive false.
    auto& executor = fetch_executor(session);
    auto steps = Web::Fetch::Fetching::prepare_main_fetch(fetch_params, controller->violation_reporter(*request), executor.known_hsts_host_provider());

    auto input = fetch_params->start_fetch_input(controller->m_fetch_id, move(steps.response), make<FetchController::EventSink>(*controller), move(network_loader));
    executor.post(Web::Fetch::Engine::Command::StartFetch { move(input) });
    return controller;
}

FetchController::FetchController(BrowsingSession& session, NonnullRefPtr<Web::Fetch::Infrastructure::FetchParams> fetch_params, FetchAlgorithms algorithms)
    : m_session(session)
    , m_fetch_params(move(fetch_params))
    , m_fetch_id(Web::Fetch::Engine::FetchEngineRecords::next_fetch_id())
    , m_algorithms(move(algorithms))
    , m_bidi_observation(BiDiObservedFetch::create({
          .resolve_network_interception = [this](auto continuation, auto decision, auto on_answered) { resolve_network_interception(continuation, move(decision), move(on_answered)); },
      }))
{
}

FetchController::~FetchController()
{
    if (m_network_loader)
        m_network_loader->requester_did_close();
}

JsonValue FetchController::webdriver_bidi_network_response(Web::Fetch::Infrastructure::Response const& response)
{
    auto* bidi = WebDriverBiDi::the();
    if (!bidi)
        return {};
    auto const& request = *m_fetch_params->request();
    // NB: Fetch response handover reports the end of a navigation's response that has no network transport.
    if (request.is_navigation_request() && !response.network_transport().has_value())
        return {};
    auto const& timing_info = m_fetch_params->timing_info();
    auto const& client = request.client_snapshot();
    auto time_origin = client ? Optional<double> { client->time_origin } : Optional<double> {};
    auto result = bidi->network_response_for_navigation(*m_bidi_observation, Web::Fetch::Fetching::observed_request(request, timing_info), Web::Fetch::Fetching::observed_response(response), timing_info, time_origin);
    if (!result.has_value())
        return {};
    return result.release_value();
}

void read_delivered_body(Web::Fetch::Infrastructure::Response const& response, Web::Fetch::Engine::LocalBodyPresentation const& body, size_t maximum_size, Function<void(Optional<ByteBuffer>)> steps)
{
    auto const* delivered_body = body.get_pointer<Web::Fetch::Engine::Delivered<Web::Fetch::Engine::NonNullLocalBodyHandle>>();
    if (!delivered_body) {
        steps({});
        return;
    }
    auto length = response.body().has_value() ? response.body()->length() : Optional<u64> {};
    auto response_body = delivered_body->handle().visit([&](auto const& bytes_or_channel) { return Web::Fetch::Infrastructure::ResponseBody { bytes_or_channel, length }; });
    auto process_result = [steps = move(steps)](Web::Fetch::Engine::WholeBodyReadResult result) mutable {
        if (auto* bytes = result.get_pointer<ByteBuffer>())
            steps(move(*bytes));
        else
            steps({});
    };
    Web::Fetch::Engine::read_whole_body(response_body, move(process_result), maximum_size);
}

void FetchController::did_read_response_body(Web::Fetch::Infrastructure::Response const& response)
{
    auto* bidi = WebDriverBiDi::the();
    if (m_cancelled || !bidi)
        return;
    auto const& timing_info = m_fetch_params->timing_info();
    Web::Fetch::Engine::Event::FetchNetworkActivity activity {
        .cors_preflight_id = {},
        .request = Web::Fetch::Fetching::observed_request(*m_fetch_params->request(), timing_info),
        .activity = Web::Fetch::Engine::Event::FetchNetworkActivity::ResponseCompleted { Web::Fetch::Fetching::observed_response(response) },
    };
    bidi->receive_network_activity(*m_bidi_observation, activity, Web::WebDriver::BiDi::end_time_of(m_fetch_params->control_block(), activity));
}

void FetchController::resolve_network_interception(Web::Fetch::Engine::ContinuationId continuation, Web::Fetch::Engine::NetworkDecision decision, Function<void(bool was_taken)> on_answered)
{
    auto session = m_session.strong_ref();
    auto was_taken = !m_cancelled && session;
    if (was_taken) {
        fetch_executor(*session).post(Web::Fetch::Engine::Command::ResolveNetworkInterception {
            .fetch_id = m_fetch_id,
            .continuation_id = continuation,
            .decision = move(decision),
        });
    }
    if (on_answered)
        on_answered(was_taken);
}

void FetchController::handle_event(Web::Fetch::Engine::EngineEvent event)
{
    if (m_cancelled)
        return;

    NonnullRefPtr protect = *this;
    event.visit(
        [&](Web::Fetch::Engine::Event::ResponseDelivery& delivery) {
            // NB: A manual redirect's response is processed like any other, and its HTTP-redirect fetch waits until the
            //     navigation processes the next manual redirect.
            if (auto& manual_redirect = delivery.manual_redirect; manual_redirect.has_value())
                m_pending_redirect = manual_redirect;
            if (m_algorithms.process_response)
                m_algorithms.process_response(delivery.response, move(delivery.body));
        },
        [&](Web::Fetch::Engine::Event::FetchNetworkActivity const& activity) {
            if (!activity.cors_preflight_id.has_value())
                m_observed_request = activity.request;
            if (auto* bidi = WebDriverBiDi::the()) {
                bidi->receive_network_activity(*m_bidi_observation, activity, Web::WebDriver::BiDi::end_time_of(m_fetch_params->control_block(), activity));
                return;
            }
            // NB: Only a WebDriver BiDi session intercepts requests, so one that went away lets the request go on.
            activity.activity.visit(
                [&](OneOf<Web::Fetch::Engine::Event::FetchNetworkActivity::BeforeRequestSent, Web::Fetch::Engine::Event::FetchNetworkActivity::ResponseStarted, Web::Fetch::Engine::Event::FetchNetworkActivity::AuthRequired> auto const& phase) {
                    if (phase.interception.has_value())
                        resolve_network_interception(*phase.interception, Web::Fetch::Engine::ContinueFetch {}, {});
                },
                [](auto const&) { });
        },
        [&](Web::Fetch::Engine::Event::TransportActivity const& activity) {
            if (m_algorithms.on_transport_activity)
                m_algorithms.on_transport_activity(activity);
        },
        [&](Web::Fetch::Engine::Event::HandleFetch& offer) {
            // https://fetch.spec.whatwg.org/#concept-http-fetch
            // 3.4. Let fetchResponse be the result of invoking handle fetch for requestForServiceWorker, with
            //      fetchParams's controller and fetchParams's cross-origin isolated capability.
            auto resolve = [weak_this = make_weak_ptr(), continuation_id = offer.continuation_id](RefPtr<Web::Fetch::Infrastructure::Response> response) {
                auto self = weak_this.strong_ref();
                if (!self || self->m_cancelled)
                    return;
                auto session = self->m_session.strong_ref();
                if (!session)
                    return;
                fetch_executor(*session).post(Web::Fetch::Engine::Command::ResolveHandleFetch {
                    .fetch_id = self->m_fetch_id,
                    .continuation_id = continuation_id,
                    .response = move(response),
                });
            };
            if (m_algorithms.handle_fetch)
                m_algorithms.handle_fetch(move(offer.request), move(resolve));
            else
                resolve(nullptr);
        },
        [&](Web::Fetch::Engine::Event::ViolationReport& report) {
            // NB: Main fetch's response check reports a violation through the engine.
            if (m_algorithms.on_violation)
                m_algorithms.on_violation(move(report.violation));
        },
        [](auto const&) { });
}

Web::ContentSecurityPolicy::ViolationReporter FetchController::violation_reporter(Web::Fetch::Infrastructure::Request const& request) const
{
    return [weak_this = make_weak_ptr(), request = NonnullRefPtr { request }](NonnullRefPtr<Web::ContentSecurityPolicy::Policy const> policy) {
        auto fetch = weak_this.strong_ref();
        if (!fetch || fetch->m_cancelled || !fetch->m_algorithms.on_violation)
            return;
        fetch->m_algorithms.on_violation(Web::ContentSecurityPolicy::violation_of_request(*request, move(policy)));
    };
}

// https://fetch.spec.whatwg.org/#fetch-controller-process-the-next-manual-redirect
void FetchController::process_the_next_manual_redirect()
{
    if (m_cancelled || !m_pending_redirect.has_value())
        return;
    auto redirect = m_pending_redirect.release_value();

    // NB: A redirect handed over after its fetch stopped has no continuation to answer.
    if (!redirect.continuation_id.has_value())
        return;

    // https://fetch.spec.whatwg.org/#concept-http-redirect-fetch
    auto steps = Web::Fetch::Fetching::prepare_redirect_hop(redirect.fetch_params, redirect.response);

    // AD-HOC: Abandon the redirect when HTTP-redirect fetch returns early, as nothing else answers it, and hand its
    //         response to the navigation as the fetch's response.
    if (auto* response = steps.get_pointer<NonnullRefPtr<Web::Fetch::Infrastructure::Response>>()) {
        auto early_response = *response;
        m_pending_redirect = move(redirect);
        resolve_redirect(Web::Fetch::Engine::Command::ResolveRedirect::Abandon {});
        if (!m_cancelled && m_algorithms.process_response)
            m_algorithms.process_response(move(early_response), Web::Fetch::Engine::NullBody {});
        return;
    }
    VERIFY(steps.get<Web::Fetch::Fetching::Recursive>() == Web::Fetch::Fetching::Recursive::No);

    // 22. Return the result of running main fetch given fetchParams and recursive.
    auto session = m_session.strong_ref();
    if (!session)
        return;
    auto& executor = fetch_executor(*session);
    auto main_fetch_steps = Web::Fetch::Fetching::prepare_main_fetch(redirect.fetch_params, violation_reporter(*redirect.fetch_params->request()), executor.known_hsts_host_provider());

    Web::Fetch::Engine::MainFetchInput next_hop { redirect.fetch_params, move(main_fetch_steps.response) };
    executor.post(Web::Fetch::Engine::Command::ResolveRedirect {
        .fetch_id = m_fetch_id,
        .continuation_id = *redirect.continuation_id,
        .resolution = Web::Fetch::Engine::Command::ResolveRedirect::Follow { move(next_hop) },
    });
}

void FetchController::accept_redirect_as_final()
{
    resolve_redirect(Web::Fetch::Engine::Command::ResolveRedirect::AcceptAsFinal {});
}

void FetchController::abandon_redirect()
{
    resolve_redirect(Web::Fetch::Engine::Command::ResolveRedirect::Abandon {});
}

void FetchController::resolve_redirect(Web::Fetch::Engine::Command::ResolveRedirect::Resolution resolution)
{
    if (m_cancelled || !m_pending_redirect.has_value())
        return;
    auto continuation_id = m_pending_redirect.release_value().continuation_id;
    if (!continuation_id.has_value())
        return;
    auto session = m_session.strong_ref();
    if (!session)
        return;
    fetch_executor(*session).post(Web::Fetch::Engine::Command::ResolveRedirect {
        .fetch_id = m_fetch_id,
        .continuation_id = *continuation_id,
        .resolution = move(resolution),
    });
}

void FetchController::cancel()
{
    if (m_cancelled)
        return;
    m_cancelled = true;
    m_pending_redirect.clear();
    // NB: The wait of a navigation for the blocking listeners of extensions ends with it.
    if (m_network_loader)
        m_network_loader->requester_did_close();
    m_fetch_params->control_block().set_state(Web::Fetch::Infrastructure::FetchControlBlock::State::Stopped);
    if (auto session = m_session.strong_ref())
        fetch_executor(*session).post(Web::Fetch::Engine::Command::Stop { m_fetch_id });
    if (auto* bidi = WebDriverBiDi::the())
        bidi->network_fetch_stopped(*m_bidi_observation, m_observed_request, m_fetch_params->request()->done(), "The navigation was stopped"sv, m_fetch_params->control_block().end_time());
}

}
