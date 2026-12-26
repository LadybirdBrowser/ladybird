/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/HashTable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibFetch/ContentSecurityPolicy/FetchIntegration.h>
#include <LibFetch/ContentSecurityPolicy/RequestViolation.h>
#include <LibFetch/Fetch/Engine/BodyPresentation.h>
#include <LibFetch/Fetch/Engine/EngineEvent.h>
#include <LibFetch/Fetch/Engine/FetchExecutor.h>
#include <LibFetch/Fetch/Engine/NetworkLoader.h>
#include <LibFetch/Fetch/Infrastructure/FetchParams.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibWebCommon/Fetch/Engine/Ids.h>
#include <LibWebCommon/Fetch/Engine/NetworkActivity.h>
#include <LibWebCommon/Loader/LoaderConfigSnapshot.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Export.h>
#include <LibWebView/Extension.h>
#include <LibWebView/Forward.h>
#include <LibWebView/PartitionedRequestServerClient.h>
#include <LibWebView/WebDriverBiDiNetworkEvents.h>

namespace WebView {

WEBVIEW_API Web::Fetch::Engine::FetchExecutor& fetch_executor(BrowsingSession&);

// Whether the UI process may read the local file that a request's file: URL names: it admitted a navigation to the
// URL, or the navigation's entry's document state held local file content.
enum class MayReadLocalFile : u8 {
    No,
    Yes,
};

// Whether the user started a navigation in the browser's UI: from the address bar, a bookmark or the command line, say.
// Only the Hub knows, as a navigation without a source document can also be a traversal that a page asked for.
enum class StartedInBrowserUI : u8 {
    No,
    Yes,
};

// Which extensions' files a navigation may load all of. It may load the other extensions' files only if they are
// web-accessible.
struct ExtensionNavigationAccess {
    enum class Scope : u8 {
        None,
        WebAccessibleResources,
        // A navigation or worker script load started by an extension, or a traversal to one of its pages.
        OneExtension,
        // A navigation that the user starts from the browser's UI.
        EveryExtension,
    };
    Scope scope { Scope::None };
    // The UUID of the extension, for OneExtension.
    String extension_uuid;
    // The source document of the navigation, which web_accessible_resources may name, if it has one.
    ExtensionResourceRequester requester;
    // The tab and the frame of the navigable, as extensions see them in the webRequest events of the navigation.
    Optional<u64> tab_id;
    NavigationFrame frame;
    // Whether the navigation is in a private session, where it loads files only of the extensions that run there.
    IsPrivate is_private { IsPrivate::No };
};

// Loads each request through a RequestServer client bound to its network partition key's sites.
class WEBVIEW_API NetworkLoader final : public Web::Fetch::Engine::NetworkLoader {
public:
    using ClientProvider = Function<ErrorOr<NonnullRefPtr<PartitionedRequestServerClient>>(Optional<NavigationRequestSites> const&)>;

    enum class ContentBlocking : u8 {
        Disabled,
        Enabled,
        EnabledWithoutRedirects,
    };

    static NonnullRefPtr<NetworkLoader> create(ClientProvider, ContentBlocking, MayReadLocalFile);
    // A loader whose network use counts towards the view's, if there is one.
    static NonnullRefPtr<NetworkLoader> create(BrowsingSession&, ViewImplementation const*, MayReadLocalFile, Optional<NavigationFrame> = {}, RefPtr<PartitionedRequestServerClient> previous_client = {});

    static ClientProvider client_provider_for(BrowsingSession&, Optional<u64> performance_owner, Optional<NavigationFrame> = {}, RefPtr<PartitionedRequestServerClient> previous_client = {});

    void set_disk_cache_enabled_for_testing() { m_disk_cache_enabled_for_testing = true; }

    void set_is_silent_web_auth_flow() { m_silent_auth_cookie_status = HTTP::Cookie::SameSiteStatus::SameSite; }

    void set_uses_proxy_autoconfig() { m_uses_proxy_autoconfig = true; }

    NavigationFrame const& navigation_frame() const { return m_extension_access.frame; }
    void set_extension_access(ExtensionNavigationAccess access) { m_extension_access = move(access); }
    // The fetch of the loader ended, so a load that starts after it waits for nothing.
    void requester_did_close();

    // The content blocker does not filter a request whose top-level creation URL's site is one of these hosts.
    void set_sites_without_content_blocking(HashTable<String> sites) { m_sites_without_content_blocking = move(sites); }

    // The settings its fetches read: the UI process's, with the site compatibility data a test gave, if any.
    NonnullRefPtr<Web::LoaderConfigSnapshot const> loader_config() const;
    void set_site_compatibility_data_for_testing(NonnullRefPtr<Web::SharedSiteCompatibilityData const> data) { m_site_compatibility_data_for_testing = move(data); }

    // Whether the embedder canceled a request that it loaded, as a blocking listener does.
    bool canceled_a_load() const { return m_canceled_a_load; }

    // The client of the request it loaded last over the network.
    RefPtr<PartitionedRequestServerClient> const& client() const { return m_client; }

    virtual bool can_load() const override { return true; }
    virtual RefPtr<Web::Fetch::Engine::NetworkTransportHandle> load(Web::Fetch::Engine::NetworkLoadRequest&, OnHeadersReceived, OnDataReceived, OnCachedBodyAvailable, OnComplete, Requests::RequestClient::TransferLease) override;

private:
    NetworkLoader(ClientProvider, ContentBlocking, MayReadLocalFile);

    virtual bool content_blocking_enabled_for_url(Optional<URL::URL> const&) const override;
    virtual bool allows_content_blocker_redirects() const override { return m_content_blocking == ContentBlocking::Enabled; }
    RefPtr<Web::Fetch::Engine::NetworkTransportHandle> load_over_the_network(Web::Fetch::Engine::NetworkLoadRequest&, OnHeadersReceived, OnDataReceived, OnCachedBodyAvailable, OnComplete, Requests::RequestClient::TransferLease);
    void load_local_file(Web::Fetch::Engine::NetworkLoadRequest&, OnHeadersReceived, OnDataReceived, OnComplete);
    void load_local_resource(Web::Fetch::Engine::NetworkLoadRequest&, OnHeadersReceived, OnDataReceived, OnComplete);
    void load_extension_resource(Web::Fetch::Engine::NetworkLoadRequest&, OnHeadersReceived, OnDataReceived, OnComplete);

    ClientProvider m_client_provider;
    ContentBlocking m_content_blocking { ContentBlocking::Disabled };
    MayReadLocalFile m_may_read_local_file { MayReadLocalFile::No };
    ExtensionNavigationAccess m_extension_access;
    ResourceRequesterID m_resource_requester_id { next_resource_requester_id() };
    bool m_requester_closed { false };
    bool m_canceled_a_load { false };
    RefPtr<PartitionedRequestServerClient> m_client;
    bool m_disk_cache_enabled_for_testing { false };
    Optional<HTTP::Cookie::SameSiteStatus> m_silent_auth_cookie_status;
    bool m_uses_proxy_autoconfig { false };
    RefPtr<Web::SharedSiteCompatibilityData const> m_site_compatibility_data_for_testing;
    HashTable<String> m_sites_without_content_blocking;
};

// The most that the Hub reads of a worker's script, which it holds whole.
static constexpr size_t maximum_worker_script_size = 256 * MiB;

// Runs the steps with nothing for a body that could not be read, or that is larger than maximum_size.
WEBVIEW_API void read_delivered_body(Web::Fetch::Infrastructure::Response const&, Web::Fetch::Engine::LocalBodyPresentation const&, size_t maximum_size, Function<void(Optional<ByteBuffer>)> steps);

// https://fetch.spec.whatwg.org/#fetch-controller
class WEBVIEW_API FetchController
    : public RefCounted<FetchController>
    , public Weakable<FetchController> {
public:
    struct FetchAlgorithms {
        // https://fetch.spec.whatwg.org/#process-response
        // Runs for each response, including a manual redirect that the fetch's owner processes, which it answers
        // with process_the_next_manual_redirect(), accept_redirect_as_final() or abandon_redirect().
        Function<void(NonnullRefPtr<Web::Fetch::Infrastructure::Response const>, Web::Fetch::Engine::LocalBodyPresentation)> process_response;
        // A violation of a policy that main fetch checks the request or its response against.
        Function<void(Web::ContentSecurityPolicy::RequestViolation)> on_violation;
        Function<void(Web::Fetch::Engine::Event::TransportActivity const&)> on_transport_activity;
        // https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
        Function<void(NonnullRefPtr<Web::Fetch::Infrastructure::Request>, Function<void(RefPtr<Web::Fetch::Infrastructure::Response>)>)> handle_fetch {};
    };

    // Where the body of an HTTP(S) response goes: it stays in RequestServer for a document or download to adopt, or it
    // is delivered to the Hub. LeftAtSource also leaves the body of a blob: response in blob_url_entry().
    enum class ResponseBody : u8 {
        LeftInRequestServer,
        LeftAtSource,
        Delivered,
    };

    enum class ManualRedirects : u8 {
        Processed,
        NotProcessed,
    };

    ~FetchController();

    friend WEBVIEW_API NonnullRefPtr<FetchController> fetch(BrowsingSession&, NonnullRefPtr<Web::Fetch::Infrastructure::Request>, NonnullRefPtr<NetworkLoader>, ResponseBody, ManualRedirects, FetchAlgorithms);

    Web::Fetch::Infrastructure::FetchTimingInfo const& timing_info() const { return m_fetch_params->timing_info(); }
    String const& blob_content_script_precursor() const { return m_blob_content_script_precursor; }
    Optional<Web::FileAPI::SerializedBlobURLEntry> const& blob_url_entry() const { return m_fetch_params->blob_url_entry(); }

    // What the process populating the navigation's document reports the response's completion to WebDriver BiDi with.
    JsonValue webdriver_bidi_network_response(Web::Fetch::Infrastructure::Response const&);

    // Reports the response's completion to WebDriver BiDi. The owner of a fetch whose response body is delivered calls
    // this once it has read the body to its end.
    void did_read_response_body(Web::Fetch::Infrastructure::Response const&);

    void process_the_next_manual_redirect();
    void accept_redirect_as_final();
    void abandon_redirect();
    void cancel();
    // Another fetch of the loader goes on for the requester, so this fetch no longer closes it.
    void hand_over_requester() { m_network_loader = nullptr; }

private:
    class EventSink;

    FetchController(BrowsingSession&, NonnullRefPtr<Web::Fetch::Infrastructure::FetchParams>, FetchAlgorithms);

    void handle_event(Web::Fetch::Engine::EngineEvent);
    void resolve_network_interception(Web::Fetch::Engine::ContinuationId, Web::Fetch::Engine::NetworkDecision, Function<void(bool was_taken)> on_answered);
    Web::ContentSecurityPolicy::ViolationReporter violation_reporter(Web::Fetch::Infrastructure::Request const&) const;
    void resolve_redirect(Web::Fetch::Engine::Command::ResolveRedirect::Resolution);

    WeakPtr<BrowsingSession> m_session;
    String m_blob_content_script_precursor;
    NonnullRefPtr<Web::Fetch::Infrastructure::FetchParams> m_fetch_params;
    Web::Fetch::Engine::FetchId m_fetch_id;
    FetchAlgorithms m_algorithms;
    Optional<Web::Fetch::Engine::Event::ResponseDelivery::ManualRedirect> m_pending_redirect;
    NonnullRefPtr<BiDiObservedFetch> m_bidi_observation;
    Optional<Web::Fetch::Engine::Event::ObservedRequest> m_observed_request;
    bool m_cancelled { false };
    // The requester of the extension files that the fetch loads.
    RefPtr<NetworkLoader> m_network_loader;
};

// https://fetch.spec.whatwg.org/#concept-fetch
WEBVIEW_API NonnullRefPtr<FetchController> fetch(BrowsingSession&, NonnullRefPtr<Web::Fetch::Infrastructure::Request>, NonnullRefPtr<NetworkLoader>, FetchController::ResponseBody, FetchController::ManualRedirects, FetchController::FetchAlgorithms);

}
