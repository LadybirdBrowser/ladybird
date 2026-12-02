/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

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
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>
#include <LibWebView/NavigationRequestServerClient.h>
#include <LibWebView/WebDriverBiDiNetworkEvents.h>

namespace WebView {

// The executor that runs the fetches of the browsing session's navigations that the UI process fetches.
WEBVIEW_API Web::Fetch::Engine::FetchExecutor& navigation_fetch_executor(BrowsingSession&);

// Whether the UI process may read the local file that a request's file: URL names: it admitted a navigation to the
// URL, or the navigation's entry's document state held local file content.
enum class MayReadLocalFile : u8 {
    No,
    Yes,
};

// Loads the requests of a navigation the UI process fetches. A request for a network partition key uses a RequestServer
// client bound to the key's sites, the same one as the request before it while the sites stay the same.
class WEBVIEW_API NavigationNetworkLoader final : public Web::Fetch::Engine::NetworkLoader {
public:
    using ClientProvider = Function<ErrorOr<NonnullRefPtr<NavigationRequestServerClient>>(Optional<NavigationRequestSites> const&)>;

    enum class ContentBlocking : u8 {
        Disabled,
        Enabled,
    };

    static NonnullRefPtr<NavigationNetworkLoader> create(ClientProvider, ContentBlocking, MayReadLocalFile);

    static ClientProvider client_provider_for(BrowsingSession&, Optional<u64> performance_owner);

    void set_disk_cache_enabled_for_testing() { m_disk_cache_enabled_for_testing = true; }

    void set_uses_proxy_autoconfig() { m_uses_proxy_autoconfig = true; }

    // The content blocker does not filter a request whose top-level creation URL's site is one of these hosts.
    void set_sites_without_content_blocking(HashTable<String> sites) { m_sites_without_content_blocking = move(sites); }

    // The settings its fetches read: the UI process's, with the site compatibility data a test gave, if any.
    NonnullRefPtr<Web::LoaderConfigSnapshot const> loader_config() const;
    void set_site_compatibility_data_for_testing(NonnullRefPtr<Web::SharedSiteCompatibilityData const> data) { m_site_compatibility_data_for_testing = move(data); }

    // The client of the request it loaded last over the network.
    RefPtr<NavigationRequestServerClient> const& client() const { return m_client; }

    virtual bool can_load() const override { return true; }
    virtual RefPtr<Web::Fetch::Engine::NetworkTransportHandle> load(Web::Fetch::Engine::NetworkLoadRequest&, OnHeadersReceived, OnDataReceived, OnCachedBodyAvailable, OnComplete, Requests::RequestClient::TransferLease) override;

private:
    NavigationNetworkLoader(ClientProvider, ContentBlocking, MayReadLocalFile);

    bool content_blocking_applies_to(Web::Fetch::Engine::NetworkLoadRequest const&) const;
    RefPtr<Web::Fetch::Engine::NetworkTransportHandle> load_over_the_network(Web::Fetch::Engine::NetworkLoadRequest&, OnHeadersReceived, OnDataReceived, OnCachedBodyAvailable, OnComplete, Requests::RequestClient::TransferLease);
    void load_local_file(Web::Fetch::Engine::NetworkLoadRequest&, OnHeadersReceived, OnDataReceived, OnComplete);
    void load_local_resource(Web::Fetch::Engine::NetworkLoadRequest&, OnHeadersReceived, OnDataReceived, OnComplete);

    ClientProvider m_client_provider;
    ContentBlocking m_content_blocking { ContentBlocking::Disabled };
    MayReadLocalFile m_may_read_local_file { MayReadLocalFile::No };
    RefPtr<NavigationRequestServerClient> m_client;
    bool m_disk_cache_enabled_for_testing { false };
    bool m_uses_proxy_autoconfig { false };
    RefPtr<Web::SharedSiteCompatibilityData const> m_site_compatibility_data_for_testing;
    HashTable<String> m_sites_without_content_blocking;
};

// The agent of a fetch that the UI process runs for a navigation, on the fetch executor of the navigation's browsing
// session. A cancelled fetch hears nothing more from the engine.
class WEBVIEW_API NavigationFetch
    : public RefCounted<NavigationFetch>
    , public Weakable<NavigationFetch> {
public:
    struct Callbacks {
        // https://fetch.spec.whatwg.org/#process-response
        // Runs for each response, including a manual redirect, which the navigation answers with
        // process_the_next_manual_redirect(), accept_redirect_as_final() or abandon_redirect().
        Function<void(NonnullRefPtr<Web::Fetch::Infrastructure::Response const>, Web::Fetch::Engine::LocalBodyPresentation)> process_response;
        // A violation of a policy that main fetch checks the request or its response against.
        Function<void(Web::ContentSecurityPolicy::RequestViolation)> on_violation;
        Function<void(Web::Fetch::Engine::Event::TransportActivity const&)> on_transport_activity;
    };

    ~NavigationFetch();

    static NonnullRefPtr<NavigationFetch> start(BrowsingSession&, NonnullRefPtr<Web::Fetch::Infrastructure::Request>, NonnullRefPtr<NavigationNetworkLoader>, Callbacks);

    Web::Fetch::Infrastructure::FetchTimingInfo const& timing_info() const { return m_fetch_params->timing_info(); }
    Optional<Web::FileAPI::SerializedBlobURLEntry> const& blob_url_entry() const { return m_fetch_params->blob_url_entry(); }

    // What the process populating the navigation's document reports the response's completion to WebDriver BiDi with.
    JsonValue webdriver_bidi_network_response(Web::Fetch::Infrastructure::Response const&);

    void process_the_next_manual_redirect();
    void accept_redirect_as_final();
    void abandon_redirect();
    void cancel();

private:
    class EventSink;

    NavigationFetch(BrowsingSession&, NonnullRefPtr<Web::Fetch::Infrastructure::FetchParams>, Callbacks);

    void handle_event(Web::Fetch::Engine::EngineEvent);
    void resolve_network_interception(Web::Fetch::Engine::ContinuationId, Web::Fetch::Engine::NetworkDecision, Function<void(bool was_taken)> on_answered);
    Web::ContentSecurityPolicy::ViolationReporter violation_reporter(Web::Fetch::Infrastructure::Request const&) const;
    void resolve_redirect(Web::Fetch::Engine::Command::ResolveRedirect::Resolution);

    NonnullRefPtr<BrowsingSession> m_session;
    NonnullRefPtr<Web::Fetch::Infrastructure::FetchParams> m_fetch_params;
    Web::Fetch::Engine::FetchId m_fetch_id;
    Callbacks m_callbacks;
    Optional<Web::Fetch::Engine::Event::ResponseDelivery::ManualRedirect> m_pending_redirect;
    NonnullRefPtr<BiDiObservedFetch> m_bidi_observation;
    Optional<Web::Fetch::Engine::Event::ObservedRequest> m_observed_request;
    bool m_cancelled { false };
};

}
